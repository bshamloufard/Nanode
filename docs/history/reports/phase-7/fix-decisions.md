# Phase 7: what was decided for each finding of the security pass

The orchestrator's decisions on the [security pass](security-pass.md).
"Fix" means fixed in this phase by an agent that did not write the code,
with a test that fails without the fix. Where a fix changes what a client
or an operator sees, the contract was changed first. The rules are in
[decision 0020](../../../decisions/0020-who-may-use-it-and-what-is-enforced.md).

| # | Decision | Who |
|---|---|---|
| H1 anyone who can sign up uses the operator's keys | Fix. `NANODE_ALLOWED_USERS` is required (`*` says "anyone who can sign in" in so many words); an unlisted user gets 403 `not_allowed` and nothing is stored for them; anonymous sign-ins are never allowed. `NANODE_MAX_SANDBOXES` gets a default that is not "no cap". The owner is asked to turn open sign-ups off (owner's list). | control fixer |
| H2 the agent can likely reach root through Daytona's toolbox | Fix what can be fixed without a real sandbox: the Daytona adapter names the vendor's in-machine ports and the daemon's firewall refuses the agent's user those ports on every address, failing closed. Suspected, not shown; a check on a real sandbox is on the owner's list. The `daytona` user's `sudo` is looked at, and narrowed only if the adapter provably still works. | sandbox fixer |
| M1 the VM class is not checked at start | Fix: the control plane calls the provider's `verify()` at start and does not start on a failure. | control fixer |
| M2 branches the agent pushes run the repository's CI with its secrets | **Stated, not closed.** Only a default-branch push is held for approval; that is the plan's rule and it is kept. What is new: decision 0020 rule 4 and the events contract say what is not enforced; the README and the owner's list tell the operator to protect default branches and give workflows read-only tokens. A warning when a repository is linked is recorded as open. The phase 1 report's "fixed" covered tags only. | orchestrator |
| M3 "deploying or spending money needs approval" is advisory | **Stated.** It was never enforceable without an egress policy or scoped secrets. Decision 0020 rule 4, events.md (Approvals) and the README say so; the plan's line is flagged to the owner in the final report. | orchestrator |
| M4 deleting a user in Supabase strands objects; the sweep is never scheduled | Fix. The trigger on `auth.users` now records an account deletion and marks the threads `deleting` instead of deleting their rows; account deletion sweeps the user's object prefixes; the service's own timer runs the sweep hourly; the cron routes start their work and answer at once. | control fixer; account implementer (prefix sweep) |
| L1 an accepted push leaves no record | Fix: a `git.pushed` event written by the control plane (events.md). | control fixer |
| L2 tokens outlive their purpose | Fix: proxy and git tokens live 15 minutes and are renewed over the daemon's connection (daemon-protocol.md). | control fixer |
| L3 cron routes | Fix: the secret must be at least 32 bytes; `--check-config` says what is off without it; the routes no longer run under the 30-second limit. | ops implementer, control fixer |
| L4 secrets reach more places than rule 12 lists | Rule 12 of decision 0019 corrected. Scrubbing workspace files in a capsule: open. | orchestrator |
| L5 an approval's `summary` is the agent's | Stated in events.md and decision 0020 rule 6; the iOS handoff already tells the app to show the checked details, and now says the rest is the agent's claim. | orchestrator |
| L6 `DELETE /v1/me` with any valid token | Fix, in the contract before it was built: the token must have been issued in the last 5 minutes. | account implementer |
| L7 CI and image pins | **Not done.** Recorded in decision 0020 as open: pin actions and base images by digest, check the scanner's checksum, add audit jobs. The control plane's new image pins its bases by digest where the digest could be established. | — |
| N1 dependencies | No known-bad version found by the reviewer; not exhaustive. `cargo audit` and `npm audit` are for the owner's CI (L7). Whether the harness's telemetry package sends anything by default: checked by the orchestrator, see the phase report. | orchestrator |
| N2 a redirect URL may be logged | Fix: the error is logged without its URL. | control fixer |
| N3 the dev stack listens on every interface | Fix: 127.0.0.1 only. | setup implementer |
| N4 an upload can land after its rows are gone | Covered by the prefix sweep in account deletion; for a single deleted thread it stays a known gap (the object is small and unreachable). | — |
| N5 long tool output is cut in the middle in events | Accepted: the cut is marked, and the full output is in the harness's session log inside the capsule. | — |
| N6 the seen-users cache | Fix, with account deletion. | account implementer |
| Design review of account deletion (6 points) | All six taken into the contract before it was built. | orchestrator, account implementer |
| Design review of the request limit (5 points) | All five taken into the contract before it was built. | orchestrator, account implementer |
| Part 1, section 6: no test runs a query as the `authenticated` role | Fix: a test that the row-level policies show a user only their own rows. | control fixer |
| Part 2, row 22: the daemon ignores HTTP proxy settings | Open, as before: Daytona sandboxes reach the control plane directly. | — |
| Part 2, row 23: Chromium without its sandbox; live views forgotten on restart | Open, as listed in the phase 5 report; decision 0018 does not accept them, it leaves them undecided. | — |

## The code review

The orchestrator's decisions on the [review of this phase's code](review.md)
(0 high, 2 medium, 10 low, 7 notes).

| # | Decision | Who |
|---|---|---|
| A1 account deletion runs inside the tick, one at a time, with network calls and no bound | Fix: the tick starts each account's work in the background (one pass per user at a time), a failing account backs off, and the object loop stops when a page deletes nothing new. | account fixer |
| A2 writes that race `DELETE /v1/me` can outlive it | Fix: the last step deletes the user's rows again under the user's lock, so nothing written during the deletion survives it. | account fixer |
| A3 the user's sockets stay open when the client hangs up during the call | Fix: closing them is part of the step that cannot be cut off, and a socket's `auth` op is refused while the account is being deleted. | account fixer |
| A4 the record of a finished deletion is dropped after 24 hours, tokens may live a week | Fix: kept for 7 days, the longest a Supabase access token can live. data-model.md changed. | orchestrator (contract), account fixer |
| A5, R4 notes | No change. One point of A5 recorded as open: without the admin key, another device that was offline keeps its refresh token and can start the empty account without anyone signing in. | — |
| R1 many addresses can fill the address table | **Open.** It needs about 100,000 IPv6 networks and harms only callers without a valid token (the linking page, expired tokens). Recorded in the phase report. | — |
| R2 the address behind Railway is unverified | The owner's list, item 21: checked on the first real deployment, before the value is trusted. | orchestrator |
| R3 the allowlist must also cover `DELETE /v1/me` and come before the per-user limit; 4403 has two meanings in the client | Fix, as part of H1. | control fixer |
| K1 the cron secret is sent as statement text | Fix: sent as a bind parameter. | scripts fixer |
| K2 `http://` accepted as the cron target | Fix: refused unless the host is this computer. | scripts fixer |
| F1 the closed ports do not cover other routes to Daytona's services | **Cannot be settled here.** Both routes (the preview proxy, the runner's proxy on the gateway address) are added to the real-account check (owner's list, item 19; the phase report). | orchestrator |
| F2 the firewall is checked once | Fix: the daemon reads its rules again on its timer and stops the agent when they are gone. | scripts fixer |
| F3 the rule also closes those ports on the internet | Stated in sandbox-provider.md. | orchestrator |
| S1 the dev stack's directory is a fixed name in a shared place | Fix: made private, and refused when it belongs to someone else. | scripts fixer |
| S2 `check-readme.sh` deletes new untracked files | Fix: it removes only what its own run made, and reads names safely. | scripts fixer |
| S3 `setup.sh` can print part of a secret from a malformed `.env` | Fix: `.env` is read as `NAME=value` lines, never run as shell. | scripts fixer |
| S4 notes on the scripts | The wait for the fakes gets a liveness check; `stop` no longer kills by a pattern that matches other programs. The fixed dev password stays (it is printed, and the stack listens on this computer only). | scripts fixer |
| Promises with no test | The account fixer adds the tests for A2, A3 and a daemon that reconnects during a deletion. The rest are listed in the phase report as untested. | account fixer |

## GitHub's CI, read at the end

Found by the orchestrator when it read GitHub's own check runs instead of
its container's; the account is in the [phase report](../phase-7.md),
"What GitHub's CI really said".

| Fault | Decision | Who |
|---|---|---|
| The capsule's capture fails on git 2.56 in a repository with no tracked file | Fix: `git add --update` with no pathspec. Carried back to the phase 3 branch and merged forward. | orchestrator |
| CI stopped at the first failing test binary | Fix: `--no-fail-fast`. Carried back likewise. | orchestrator |
| On GitHub the tests that need root or the screen skipped themselves and counted as passed | Fix: CI installs the screen's programs, runs the tests as root and fails on any `SKIPPED` line. This branch only. | orchestrator |
| A screen test took its screenshot after a fixed half second | Fix: it waits until the page is in the screenshot. | orchestrator |
| The reports of phases 3 to 6 named CI as evidence | Corrected in each report. | orchestrator |

## The newcomer test

What was done about each fault in the [newcomer's report](newcomer.md),
by its number there.

| # | Decision | Who |
|---|---|---|
| 1 the check called the sandbox ready with no snapshot of Nanode's image | Fix: `DAYTONA_SNAPSHOTS` is required with the Daytona provider; the service does not start without it and the check names it. | newcomer fixer |
| 2 the README did not say what `--start` on your own computer is for | README: it is a check that the service boots and migrates, not a deployment. | orchestrator |
| 3 `install-cron.sh` does not read `.env`; `cron: ok` with an `http` address | Fix: `--env-file`, read as `setup.sh` reads it; the check says the jobs need `https`; README shows both forms. | newcomer fixer, orchestrator |
| 4 the check never mentioned `SUPABASE_SECRET_KEY` | Fix: an "account deletion" line. | newcomer fixer |
| 5 no port or browser option in "Try it" | README. | orchestrator |
| 6 the video of demo 3 was written into the clone | README: written to `/tmp`. | orchestrator |
| 7 vendor steps left to searching | README: where each value is found, marked as written from knowledge of the vendors' dashboards and not tried; which settings are optional. | orchestrator |
| 8 `openssl` lengths differ; "item none" for the allowlist; a trailing slash | Fix: one command everywhere; items 16 and 17 named; a trailing slash is dropped and `.env.example` says so. | newcomer fixer |
| 9 `demo.sh --help` started the demo; a killed run left its stack | Fix: `--help`, unknown arguments refused, SIGTERM and SIGHUP stop the stack. The leftover could not be reproduced with a signal a script can catch. | newcomer fixer |
| 10 `account delete` ends the fake stack's user | README says so. | orchestrator |
| 11 small messages | Fixed: the build message, the reason for a bad `.env` line (never its content), the URL parser's wording, `whoami` saying its message twice. Left: `nanode-dev-ci-fail` printing only the status, `term --exec` printing escape sequences when piped. | newcomer fixer |
| 12 the owner's list is written to one owner | A paragraph at its top says how someone else reads it. | orchestrator |
