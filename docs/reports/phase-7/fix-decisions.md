# Phase 7: what was decided for each finding of the security pass

The orchestrator's decisions on the [security pass](security-pass.md).
"Fix" means fixed in this phase by an agent that did not write the code,
with a test that fails without the fix. Where a fix changes what a client
or an operator sees, the contract was changed first. The rules are in
[decision 0020](../../decisions/0020-who-may-use-it-and-what-is-enforced.md).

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
