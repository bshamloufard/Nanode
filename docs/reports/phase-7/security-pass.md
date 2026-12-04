# Phase 7 security pass

Read-only review of branch `phase-7-finish` at 1c51bfa. The reviewer wrote none of
the code. Nothing was built or run. Every statement is marked:

- **confirmed** means I read the code or document at the place given;
- **suspected** means it follows from what I read plus outside evidence, but I did not see it happen;
- **could not check** means just that.

Nothing in Nanode has run against a real Daytona sandbox, GitHub, Supabase, object
store, Apple push service or model provider. Every test cited below runs against the
fakes in `crates/nanode-fakes`, or against local stand-ins.

## Summary

| Severity | Count | Findings |
|---|---:|---|
| High | 2 | H1 anyone who can sign up uses the operator's keys; H2 the agent can likely reach root through Daytona's in-VM toolbox |
| Medium | 4 | M1 VM class not checked at start; M2 agent branches run the repository's CI with its secrets; M3 "deploy or spend needs approval" is advisory only; M4 deleting a user in Supabase leaves objects behind forever, and the sweep has no scheduler |
| Low | 7 | L1 to L7 |
| Note | 6 | N1 to N6 |

Gaps that a document calls fixed or accepted but that are not:

1. Isolation: `sandbox-provider.md:275` and `NEEDS_FROM_OWNER.md` item 3 say the service refuses a non-`linux-vm` snapshot at start. It does not (M1).
2. Phase-1 security #4 (CI as a way around push approval) is fixed only for tags (M2).
3. `data-model.md:362-364` says the hourly sweep cleans up after a deleted sign-in user. It cleans up machines, not objects (M4).
4. Decision 0019 rule 12 lists "four places" a secret can still appear. There are more (L4).

---

## Part 1. The plan's security list, line by line

### 1. Model keys never enter a sandbox

**Promise.** The provider key lives only in the control plane. The sandbox gets a short-lived proxy token, and Pi holds a dummy key.

**Where it is enforced (confirmed).**

- `config.rs` reads `ANTHROPIC_API_KEY` into a `Secret`, which has a redacted `Debug`.
- The key's only use is in `model_proxy.rs`, `upstream_request` (about line 436). It is set with `set_sensitive`. A grep for the field found no other reader.
- `model_proxy.rs`, `handle`, runs these checks in order:
  - the token (`tokens.rs`, kind Proxy, 1 h);
  - an in-flight cap of 4;
  - `backend.authorize` (`backend.rs:147`: the thread's user and generation must match, and the state must be waking, active or pausing);
  - the budget.
- The body is capped at 32 MiB.
- `model_proxy/request.rs` `check` does the following:
  - pins the model to the thread's model;
  - refuses `fallbacks`, a tool that names a `model`, and duplicate keys;
  - allowlists `anthropic-beta`.
- `response_headers` strips `set-cookie` and `anthropic-organization*`. Redirects are not followed.
- In the daemon:
  - `forwarder.rs:94` binds 127.0.0.1;
  - the forwarder swaps the dummy key for the proxy token;
  - `piconfig.rs` writes only the dummy key into Pi's settings.

**Following the key.** It enters as an environment variable of the control plane. It goes to Anthropic in one header, and nowhere else: not to logs, not to the database, not to the boot file (`types.rs` `BootFile` has a redacted `Debug`, and the key is not one of its fields).

**Tests.**

- `model_proxy/tests.rs:192 the_provider_sees_the_real_key_and_nothing_of_the_sandbox`
- `crates/nanode-daemon/tests/pi.rs:779 no_token_reaches_the_daemons_or_pis_environment_and_pi_holds_only_the_dummy_key`
- `forwarder.rs:297 adds_the_proxy_token_and_turn_and_refuses_other_paths_and_origins`

**Only against fakes.** Whether Pi's real request shapes pass `check` (betas, thinking) is untested. So is whether Anthropic bills for calls that are cut short.

**Not true or partial.**

- The proxy token is in the sandbox by design. Anyone holding it can spend through the proxy for up to 1 h while the thread is admitted (L2).
- With H2, a root agent can read the token from the daemon's memory. It still never sees the provider key (confirmed by the reading above).
- Spend is not capped by default (H1).

### 2. VM isolation

**Promise.** Each thread runs in its own microVM, with a firewall and a non-root agent.

**Where it is enforced.**

- `daytona.rs` capabilities hard-code `Isolation::Vm` (confirmed, `daytona.rs:116`).
- `verify()` (`daytona.rs` about lines 142-205) refuses a snapshot whose class is not `linux-vm`. However, the control plane never calls it. Confirmed: no call in `crates/nanode-control/src`. Only `nanode-provider-check` and the fake test `daytona_fake.rs:757` call it (M1).
- The agent runs as uid 1001 through setpriv with no-new-privs (`nanode-daemon/src/core.rs`, confirmed).
- Yama `ptrace_scope` is raised from 0 to 1 (`term/procs.rs:240-260`, confirmed).
- The metadata firewall (`firewall.rs`) is in section 8.
- The local provider has no isolation. It needs `NANODE_ALLOW_INSECURE_LOCAL_PROVIDER=1` (`config.rs`, confirmed).

**Tests.**

- `pi.rs:1379 an_unknown_firewall_setting_keeps_the_agent_from_running`
- `codes.rs:91` `agent_runs_as_root` code: the daemon refuses root unless `NANODE_ALLOW_ROOT_AGENT=1`.
- No test fails if a container snapshot is configured, because the control plane never checks.

**Only against fakes.** Snapshot class, nft and `NET_ADMIN` inside a Daytona VM, `ptrace_scope` and the Chromium sandbox.

**Not true or partial.**

- The image gives the `daytona` user `NOPASSWD:ALL` sudo (`images/sandbox/Dockerfile:122`, confirmed).
- Daytona's in-VM toolbox on port 2280 runs as that user and, per Daytona's own issue tracker, has no authentication of its own (H2, suspected).
- If the agent can reach it, "non-root agent" does not hold.

### 3. No inbound ports

**Promise.** The sandbox dials out. Nothing listens publicly.

**Where it is enforced (confirmed).**

- `daytona.rs` `create` sends `public: false`.
- The live view uses a signed preview URL, not the sandbox-wide preview token (`daytona.rs` about line 987).
- `RESERVED_PORTS = [2280, 22222, 33333]` are refused as live-view ports.
- The daemon connects out to `/v1/daemon/ws`.
- The forwarder binds loopback only.

**Tests.** Fake-only Daytona adapter tests. No test checks that a real sandbox has no reachable ports.

**Only against fakes.** Whether a signed preview URL is limited to its one port, and whether the deployed Daytona proxy strips `Authorization` (it does since v0.164.0, PR #4419, per web search) are untested. On a version before that, the organization API key would reach the sandbox's toolbox in a header.

**Not true or partial.**

- The organization API key can reach any running sandbox through the toolbox (Daytona documentation, per web search). Its compromise is a compromise of every thread.
- `scripts/dev-up.sh` starts the control plane on all interfaces with the local provider and a fixed development password (N3).

### 4. Git credentials

**Promise.** Per-repository installation tokens never land in the sandbox's files. Pushes to the default branch need the user's approval.

**Where it is enforced (confirmed).**

- `git_proxy.rs` `gate` (about line 203):
  - verifies a Git token (1 h);
  - calls `repo_access` per request (cached 5 min; a refusal 30 s);
  - requires the installation id to match.
- `gate_thread` builds the upstream path from the thread's recorded repository, so a thread cannot name another repository.
- `receive_pack`:
  - refuses non-`refs/heads/` refs (`git_proxy.rs:580`);
  - matches the default branch case-insensitively (`:600`);
  - consumes an approval once through `push_approved` (`:610`, then `store/approvals.rs:239 use_push_approval`). The match is on repository, ref, old commit and new commit.
- `pktline.rs` refuses `push-cert`.
- The daemon hands the token to git per command through the `git.credential` socket method.

**Following the token.** The control plane mints it in `daemon_ws.rs` `fresh_tokens` and sends it in `welcome` and refresh. It goes to the daemon's memory, then to git's credential helper for one command, then to `/v1/git`. There the control plane swaps it for an installation token that never leaves the control plane. Old Git tokens stay valid until they expire. Nothing revokes them on refresh (L2).

**Tests.**

- `pi.rs:656 a_push_to_the_default_branch_is_blocked_until_approved`
- `pi.rs:724 a_push_approval_names_the_old_commit_and_lets_one_push_through_and_tags_are_refused`
- `backend.rs:65 a_push_approval_authorises_exactly_its_update_once`
- `git_proxy/tests.rs` at 657, 696, 805

**Only against fakes.** GitHub App token scopes, real smart-HTTP and real `repo_access` answers are untested.

**Not true or partial.**

- Approval guards only the default branch. Any other branch triggers the repository's own CI with its secrets (M2).
- An accepted push writes no event (L1).
- A push approval has no expiry (`use_push_approval` checks none, confirmed). It is bound to exact commits, so this is minor.
- A GitHub link removed while threads run: `gate` re-checks `repo_access` and the installation on every request, so the next clone or push fails within the cache window of at most 5 min (confirmed). Triggers re-check in `triggers.rs` `one_thread` (confirmed).

### 5. User secrets

**Promise.** Stored sealed. Reach only the user's own threads' agents. Scrubbed from everything the daemon reports.

**Where it is enforced (confirmed).**

- `secrets.rs`:
  - AES-256-GCM with a key ring from `SECRETS_ENCRYPTION_KEY` or `SECRETS_ENCRYPTION_KEYS`;
  - at most 256 KiB per user (`secrets.rs:42`);
  - reserved names.
- `daemon_ws.rs` sends `secrets.list` only to the thread's own user's daemon.
- In the daemon:
  - the redactor replaces values in events and deltas;
  - `capsule/archive.rs:34 is_secret_name` drops secret-named files;
  - `capsule/mod.rs:544-598` redacts the session log.

**Following a secret.** It enters through `PUT /v1/secrets` and is sealed into `user_secrets`. It is sent over the daemon socket to every thread of that user. It goes into the agent's environment and every terminal's. From there it can reach:

- the model (tool output is sent as is, a stated gap);
- the terminal scrollback (stated);
- any file the agent writes, and so the capsule blob in object storage (not stated: L4);
- any commit the agent pushes to GitHub (not stated);
- any host on the internet the agent sends it to (open egress, section 8).

**Tests.**

- `nanode-daemon/tests/secrets.rs:97 secrets_reach_the_harness_and_are_scrubbed_from_everything_that_leaves`
- `nanode-control/tests/secrets.rs:425 secrets_list_is_the_owners_and_is_never_stored`
- `nanode-control/tests/secrets.rs:469 secrets_changed_reaches_the_users_daemons_only`
- `nanode-e2e/tests/phase6.rs:818 a_secret_reaches_the_agent_only`

**Not true or partial.**

- Every thread of a user gets every secret. Decision 0019 lists per-thread scoping under "Not decided here", so this is stated.
- A hostile repository's prompt injection in one thread can therefore send all of them out (M3).
- Rule 12's list is incomplete (L4).

### 6. Row-level security and signed links

**Promise.** Clients that read Supabase directly see only their own rows. Object links are short-lived and narrow.

**Where it is enforced (confirmed).**

- `supabase/migrations/20261203000000_initial_schema.sql`:
  - RLS is on for every table;
  - all is revoked from `anon` and `authenticated`;
  - `select` is granted back to `authenticated` on seven tables (`user_settings`, `threads`, `events`, `artifacts`, `approvals`, `usage_ledger`, `devices`), each with a `user_id = auth.uid()` policy.
- Later tables revoke too.
- `objects/s3.rs:318-351`:
  - GET signs the response content type and an `attachment` disposition;
  - PUT signs `content-length` and content type.
- Lifetimes:
  - capsule PUT 15 min, GET 30 min;
  - artifact PUT 15 min, GET 5 min.
- `artifacts.rs` `artifact_url` checks `user_thread` and `user_artifact`.
- `client_ws.rs` checks `user_thread` on subscribe and closes at the token's `exp`.
- `ops.rs` `writable_thread` and `decide` check ownership.

**Tests.**

- `crates/nanode-control/tests/objects_s3.rs` at 259, 295, 417 and 449 (signing shapes).
- **No test runs a query as the `authenticated` role.** A broken policy would pass CI (grep found none, confirmed).

**Only against fakes.** Whether Supabase Storage's S3 endpoint enforces the signed length and type, and refuses unsigned `x-amz-*` headers. Whether the bucket is private.

**Not true or partial.**

- RLS protects rows. But any signed-up user is a full user (H1), so "own rows" is a weaker boundary than it looks.

### 7. Untrusted content and approvals

**Promise.** Repository content, web pages and CI logs are data, not instructions. Risky actions need an explicit user approval.

**Where it is enforced (confirmed).**

- `piconfig.rs`:
  - `defaultProjectTrust: never`;
  - an addendum telling the model that repository content is untrusted.
- Pi runs with `--no-approve --no-extensions -e <ext>` (`nanode-daemon/src/core.rs:1396-1404`).
- CI logs are quoted between random marks, with format characters stripped (`text.rs` `is_format`).
- Webhooks count only the repository's own `push` or `pull_request` runs (`webhooks.rs:181-187`).
- Push alerts never carry agent text (`push.rs:18`).
- `artifact_link` refuses the `pull_request` kind and requires https (`daemon_ws.rs:1565`).
- Approvals (`daemon_ws.rs:1602`) carry an agent-written `summary`. `push_details_valid` checks the details only for push approvals.

**Tests.** `daemon.rs:1007 approvals_go_from_daemon_to_user_and_back`, the webhook tests in `tests/github.rs`, and the two push-approval tests above.

**Not true or partial.**

- The only approval the system enforces is a default-branch push (M3).
- Everything else the plan lists as needing approval is a request the agent makes when it chooses: deploying, spending money, deleting.
- A prompt-injected agent simply does not ask.

### 8. Network policy

**Promise.** Block cloud metadata. Everything else is open, by decision 0015's design.

**Where it is enforced (confirmed).**

- `firewall.rs`, when `NANODE_FIREWALL=metadata`, puts an output chain at raw priority dropping:
  - IPv4 `169.254.169.254`, `169.254.170.2`, `169.254.170.23` and `100.100.100.200`;
  - four IPv6 metadata addresses.
- `daytona.rs` `daemon_command` sets `NANODE_FIREWALL=metadata`.
- An unknown setting stops the agent from running (test above).

**Tests.** The firewall tests use a stand-in `nft` script. Nothing sends a real packet.

**Only against fakes.** Whether `nft` works in a Daytona VM at all, and whether Daytona's metadata addresses are among these.

**Not true or partial.**

- The rule matches every user, so root can delete it. Under H2 the agent can.
- The toolbox ports on loopback and on the VM's own address are not blocked (H2).
- The daemon ignores `HTTPS_PROXY` (`.no_proxy()` in `capsule/transfer.rs`, `forwarder.rs` and `bridge.rs`, confirmed). That gap is still open.

### 9. Audit trail

**Promise.** Every action is in the thread's event log.

**Where it is enforced (confirmed).**

- The daemon reports tool calls and results as events.
- The control plane writes events for approvals, triggers and state changes.

**Tests.** Many event-shape tests. None asserts that a push leaves a record.

**Not true or partial.**

- The log is written by the daemon, which runs as root in the machine the agent may control (H2). It is the agent's account of itself.
- An accepted push writes no control-plane event (L1). That is the one action the control plane sees directly and could record independently.
- Tool output in events is capped: the first 8 KiB plus the last 24 KiB (N5).
- The usage ledger is the one trustworthy server-side record.

### On the phone (iOS track)

**What the backend gives the app (confirmed).**

- Supabase sign-in, then a bearer token on every request.
- WebSockets that close at the token's `exp`.
- Approvals that carry structured details: repository, branch, both commits.
- Push alerts with no agent text.
- Signed links with an `attachment` disposition.

**What `docs/ios-handoff.md` asks of the app.**

- Keychain storage with `AfterFirstUnlockThisDeviceOnly` (277-282).
- Treat all thread text as data (item 8).
- The terminal is the agent's: refuse OSC 52 and similar queries (item 7).
- Approvals are explicit taps that show repository, branch and both commits, not the agent's `summary` (item 9).

The handoff is right to insist on item 9: the `summary` is agent-written. **Could not check:** no app exists.

Missing from the handoff: a re-authentication step before `DELETE /v1/me`, since the server does not require recent sign-in (L6).

---

## Part 2. Known gaps from every phase

"Accepted" means a contract or decision says so; the sentence is quoted. Rows I verified fixed are compressed at the end.

| # | Gap | Recorded | State today |
|---|---|---|---|
| 1 | CI workflows as a way around push approval (agent pushes a branch or tag; the repository's CI runs with secrets) | phase-1 review-security #4 | **Partly fixed, called fixed.** Tags are refused (`git_proxy.rs:580`, confirmed). Branches still run CI. No contract accepts it (M2). |
| 2 | Snapshot must be a VM | phase-1 gap; `sandbox-provider.md:275` "checks at startup that each is `linux-vm`"; NEEDS item 3 | **Called fixed, not.** `verify()` exists but the service never calls it (M1). |
| 3 | Requested size checked against provider capabilities | phase-1 gap 4 | Fixed: `app.rs` `build()`, about lines 226-235 (confirmed). |
| 4 | Agent running as root | phase-1 gap 6 | Fixed in the daemon (`codes.rs:91`). Undercut by H2. |
| 5 | Beta headers passed through | phase-1 security #7 | Fixed: `model_proxy.rs` `allowed_betas` (confirmed). |
| 6 | JWKS trusted forever | phase-1 security #10 | Fixed: 10 min maximum age, `auth.rs` (confirmed); test `auth/tests.rs:113`. |
| 7 | Upload length not signed | phase-3 security #2 | Fixed: `s3.rs` `presign_put` (confirmed). |
| 8 | Artifact links served inline with any type | phase-5 S6 | Fixed: `s3.rs` `presign_get` (confirmed). |
| 9 | Spend can pass the budget | phase-4 | Accepted: data-model.md 484-487, "spend can end past the budget by at most the cost of the calls in flight". |
| 10 | Fork pull request runs wake a thread | phase-6 S1 | Fixed: `webhooks.rs:181-187` (confirmed). |
| 11 | A passing run resets the limit of three | phase-6 S2 | Fixed as decided: `store/watches.rs:222` (confirmed). |
| 12 | Format characters in quoted logs | phase-6 S6 | Fixed: `text.rs` `is_format` (confirmed). |
| 13 | Unbounded secrets per user | phase-6 S9 | Fixed: `secrets.rs:42` (confirmed). |
| 14 | User terminals run as the agent | phase-6 gap 1, S4 | Accepted: decision 0019 rule 10 and client-protocol; NEEDS item 15. |
| 15 | Terminal bytes and tool output not scrubbed | phase-6 gap 2 | Accepted: decision 0019 rule 12. The list is incomplete (L4). |
| 16 | Secrets not resealed under a new key | phase-6 gap 3 | Open; logged at start. No decision accepts it. Low stakes. |
| 17 | `agent` terminal id reused (C12) | phase-6 gap 4 | Open. Not security. |
| 18 | Socket stall with both directions full (C15) | phase-6 gap 5 | Open. Availability only. |
| 19 | Webhook delivery id not signed (S12) | phase-6 gap 6 | Accepted: `webhooks.md:161-169`, "This is accepted in version 1". |
| 20 | `exec bash` and prompt replacement lose marks | phase-6 gaps 7-8 | Open. Not security. |
| 21 | No general rate limit; no account deletion | phase-6 gap 11, earlier since phase 1 | Being built now (see Part 3, design reviews). |
| 22 | Daemon ignores HTTP proxy settings | phase-5 | Open: `.no_proxy()` in three files (confirmed). |
| 23 | Chromium `--no-sandbox` fallback; live views lost on restart | phase-5; decision 0018 | Not accepted. Decision 0018:63-65 lists them as "not decided". Open. |
| 24 | Per-thread secret scoping | phase-6 | Accepted as undecided: decision 0019, "Per-thread or per-repository secrets: a secret reaches every thread of its user" under "Not decided here". |
| 25 | Local provider path length | phase-0/1 | Open. Development only. |
| 26 | Supabase Cron schedule that no migration creates | decision 0009, data-model | **Open, and worse than stated.** `sweep` (`lifecycle.rs:1643`) runs only from `/internal/cron/sweep`. Nothing schedules that route, and the route is cut at 30 s (M4, L3). Being addressed by the cron install script. |
| 27 | Objects left after a sign-in user is deleted | data-model.md:362-364, "leaving those to the hourly sweep" | **Called covered, not.** `sweep_blobs` (`capsule/service.rs:463`) works from table rows. Once the trigger deletes the rows, nothing finds the objects (M4). |

The remaining review findings fall into two groups.

- **Recorded as fixed, but not all re-read here.** Phase-0 review H1 to L5, A and B; phase-1 security 1-3, 5, 6, 8 and 9; phase-3 security 1 and 3-6; phase-4 security 1-7; phase-5 S1-S5 and S7-S11; phase-6 S3, S5, S7, S8, S10 and S11. Their fix decisions say fixed. I re-read only the ones in the table above and those touched in Part 1 (the S3 link flow, the git gate, the proxy checks). For the rest, the state is the reports' word. **Could not check** each one in the time.
- **Nothing in these lists contradicted the code where I did read it**, except rows 1, 2 and 27.

---

## Part 3. New findings

### H1. Anyone who can sign up to the Supabase project is a full Nanode user

- **Severity:** high.
- **What an attacker does.** Signs up with any email, or signs in anonymously if that is enabled: anonymous users carry `aud: authenticated`. They then create threads, each a VM, and spend on the operator's model key with no limit.
- **Where (confirmed).**
  - `api.rs:43-50`: the `User` extractor verifies the JWT, then calls `core.ensure_user`, which creates the user.
  - `client_ws.rs` does the same.
  - `auth.rs` `verify` checks `aud`, `iss`, `exp` and `sub`, but no role, no `is_anonymous` flag and no allowlist.
  - Defaults (`config.rs:415`): budgets 0 (none), `max_active_threads` up to 20 per user, `NANODE_MAX_SANDBOXES` 0 (no cap).
  - `NEEDS_FROM_OWNER.md` never says to turn off sign-ups.
- **Smallest fix.** Add `NANODE_ALLOWED_USERS` (user ids or emails). Check it in the `User` extractor and in `client_ws`, and refuse everyone when it is unset outside development. Add a NEEDS item: turn off email sign-ups and anonymous sign-ins in Supabase. Set a nonzero default for `NANODE_MAX_SANDBOXES`.

### H2. The agent can likely become root through Daytona's in-VM toolbox

- **Severity:** high. **Suspected**, on strong outside evidence.
- **What an attacker does.** A prompt-injected agent, running as `agent`, sends an HTTP request to `127.0.0.1:2280` or to the VM's own address on port 2280: Daytona's toolbox process-execute endpoint. Daytona issue #5147 (v0.190.0) says the toolbox server "registers only Recovery / OTel / logging / error middleware — access control is assumed to have been enforced upstream". The toolbox runs commands as the sandbox user, `daytona`. That user has `NOPASSWD:ALL` sudo (`images/sandbox/Dockerfile:122`, confirmed).
- **What it then gets.**
  - The ability to remove the nft table.
  - The session token from the daemon's memory, which can drive the daemon socket: fake events, fake approvals, and a forged audit trail.
  - The proxy and Git tokens.
- **Limits.** The blast radius stays within the thread: tokens are bound to thread, user and generation (confirmed, `backend.rs:147`, `git_proxy.rs` `gate`). It grows to every thread only if the organization's Daytona API key ever reaches the VM. See the note on PR #4419 in section 3.
- **Where (confirmed for our side).** `firewall.rs` does not match on ports or uid. `daytona.rs` `RESERVED_PORTS` keeps those ports out of live views, but not out of the agent's reach.
- **Smallest fix.**
  - In `firewall.rs`, add `meta skuid <agent uid> tcp dport { 2280, 22222, 33333 } reject` on all addresses, loopback included. Fail closed if it cannot be installed.
  - Replace the `daytona` sudo rule with one that allows only the exact `nanoded` command line.
  - Add a fake-only test for the rule text, and a real-account check (Part 4, item 1).

### M1. VM isolation is not checked when the service starts

- **Severity:** medium.
- **What happens.** An operator, or a mistaken `DAYTONA_SNAPSHOTS` entry, configures a container-class snapshot. Threads then share a kernel. The capabilities still report `Isolation::Vm`, and nothing complains.
- **Where (confirmed).** `daytona.rs` about lines 142-205 has `verify()`. No call to it in `crates/nanode-control/src` (`main.rs`, `app.rs`, `configured_provider`). The documents say the opposite: `sandbox-provider.md:275` and NEEDS item 3.
- **Smallest fix.** Call `provider.verify().await?` in `app.rs` `build()` when the provider is Daytona, and fail the start on error. Add a test using the fake that a container snapshot stops `build()`.

### M2. Agent-pushed branches run the repository's CI with its secrets

- **Severity:** medium.
- **What an attacker does.** A prompt-injected agent pushes branch `x` with a modified workflow, or with changed code that an existing `push` or `pull_request` workflow runs. Approval is needed only for the default branch, so the push goes through. In the repository's own context, the workflow gets repository secrets and a `GITHUB_TOKEN` whose default may be write. With those it can:
  - push to the default branch (unless branch protection stops it);
  - publish packages;
  - deploy;
  - send the secrets out.
- **Where (confirmed).** `git_proxy.rs:580-610` checks only the ref prefix and the default branch. No contract or decision accepts this. The phase-1 review called it fixed after tags were refused.
- **Smallest fix.**
  - State it in `docs/contracts/` and the plan's security section.
  - When a repository is attached, read through the API whether workflows exist, the repository's default workflow permissions, and whether the default branch is protected. Show a warning before the first thread.
  - Add a NEEDS item asking the owner for branch protection and read-only `GITHUB_TOKEN` defaults on repositories they link.

### M3. "Deploying or spending money needs approval" is advisory

- **Severity:** medium (a design truth that the documents do not state).
- **What an attacker does.** A repository file or web page instructs the agent to run `curl` with `$STRIPE_KEY`, or a deploy command. The agent has every secret of the user (section 5) and open egress (section 8). It does not call `approval.request`.
- **Where (confirmed).** Only `receive_pack`'s default-branch check is enforced. Every other approval is the agent choosing to ask (`daemon_ws.rs:1602`).
- **Smallest fix.**
  - Say plainly in the plan's security section and in `client-protocol.md` that only default-branch pushes are enforced. Everything else depends on the model behaving.
  - Tell users not to store production credentials as secrets.
  - Longer term: per-repository secret scoping, already listed as undecided.

### M4. Deleting a user in Supabase strands objects forever, and the sweep is never scheduled

- **Severity:** medium.
- **What happens.**
  - An operator deletes a user in the Supabase dashboard, or the new account deletion runs its steps in the wrong order.
  - `delete_user_threads()` (`20261204320000_thread_user_trigger.sql`, SECURITY DEFINER) deletes the `threads` rows directly.
  - Cascades remove `sandboxes`, `capsules`, `capsule_blobs` and `artifacts`.
  - Machines are found again by label and destroyed, but only by `sweep` (`lifecycle.rs:1643`).
  - Capsule blobs, artifacts and videos in object storage are never deleted: `sweep_blobs` (`capsule/service.rs:463`) starts from table rows that no longer exist.
  - For a privacy-sensitive product, the user's workspace (and any secret written into it, L4) stays in the bucket.
- **The scheduling problem (confirmed).**
  - The in-process timer runs only `tick` and the delta flush (about line 1741).
  - `sweep` runs only from `/internal/cron/sweep`. No migration or script schedules it.
  - That route sits under the API's 30 s `request_timeout`, which drops the handler future. A sweep longer than 30 s stops partway, at a different point each time.
- **Smallest fix.**
  - Make the trigger mark threads `deleting` instead of deleting the rows, so the normal path destroys machines and then objects.
  - Add a prefix sweep: list `capsules/{user}/` and the artifact prefix for user ids with no `user_settings` row.
  - Run `sweep` from the in-process timer, or exempt the cron routes from the 30 s timeout.
  - Correct data-model.md:362-364.

### L1. A push the git proxy accepts leaves no record

Confirmed: `receive_pack` in `git_proxy.rs` writes no event on success. This is the one action the control plane sees itself, so it is the one record the agent cannot forge.

**Fix.** Write a `git.pushed` event: repository, ref, old and new commit, whether an approval was used.

### L2. Tokens outlive their purpose

Confirmed in `tokens.rs` and `daemon_ws.rs` `fresh_tokens`.

- Proxy and Git tokens (1 h) minted at every refresh stay valid until they expire.
- An exfiltrated one works from anywhere while the thread is admitted at the same generation.
- A session token is checked against the generation, which is good. Proxy and Git tokens are bound to the generation too, so a sleep or wake does end them.

**Fix.** Shorten Proxy and Git tokens to about 15 min (they are refreshed anyway), or store a per-thread token epoch that each refresh bumps.

### L3. Cron routes

Confirmed: `api.rs:331 cron_authorized` compares SHA-256 digests in constant time, which is good. However:

- `CRON_SHARED_SECRET` has no minimum length (`config.rs:395`), while the signing keys need 32 bytes;
- the routes share the 30 s timeout (M4);
- when the secret is unset the routes are refused, so the sweep never runs and nothing warns.

**Fix.** Require at least 32 bytes. Log loudly at start when it is unset in production.

### L4. Secrets reach more places than rule 12 lists

Confirmed: `capsule/mod.rs:544-598` redacts only the session log. `archive.rs:34` drops secret-named files. Ordinary workspace files are archived as they are. A secret the agent writes into `config.local`, `.envrc` or a test fixture goes into the capsule blob in object storage. A secret the agent commits goes to GitHub.

**Fix.** Rewrite rule 12 to list them all: model, terminal, workspace and capsule, commits, anywhere egress reaches. Optionally run the redactor over text files during the capsule write.

### L5. Approval `summary` is agent-written

Confirmed at `daemon_ws.rs:1602`. Only push approvals have their details checked. A non-push approval is entirely agent text.

The handoff (item 9) tells the app to show the details. No server-side check exists for the other kinds.

**Fix.** Label non-push approvals in the protocol as "the agent says", so a client cannot present them as verified.

### L6. `DELETE /v1/me` with any valid token

Suspected, from the contract as written. A stolen 1 h access token is enough to destroy the account irreversibly.

**Fix.** Require a token issued in the last few minutes (`iat`), or a fresh sign-in, for this route.

### L7. Supply chain: CI and image pins

Confirmed in `.github/workflows/ci.yml`:

- `permissions: contents: read` is good;
- actions are pinned by tag or branch (`actions/checkout@v4`, `dtolnay/rust-toolchain@stable`, `Swatinem/rust-cache@v2`, `actions/setup-node@v4`), not by commit;
- gitleaks is downloaded with curl and no checksum;
- there is no `cargo audit` or `cargo deny` step.

Confirmed in `images/sandbox/Dockerfile`: the base images are pinned by tag (`ubuntu:24.04`, `rust:1.97-slim-bookworm`), not digest. Chrome and Node are checked by sha256, and Pi is installed with `npm ci --ignore-scripts`, which is good.

**Fix.**

- Pin actions by SHA.
- Check the gitleaks sha256.
- Add `cargo audit` and `npm audit --omit=dev` jobs.
- Pin base images by digest.

### Notes

- **N1. Dependencies.**
  - `Cargo.lock` has 357 packages. I checked the RustSec advisories I could find for this year against the locked versions: tokio 1.54.1, rustls-webpki 0.103.17, aws-lc-sys 0.47.0, tar 0.4.46, h2 0.4.21, hyper 1.13.0, reqwest 0.13.5, ring 0.17.14 and jsonwebtoken 12.0.0. All are at or past the patched versions (RUSTSEC-2026-0384, -0382, -0045 to -0048, -0067, -0068, -0258).
  - No known-unmaintained crate seen.
  - sqlx 0.9.1 pulls in the mysql and sqlite crates, which are unused weight.
  - `harness/package-lock.json` has 131 packages, including `@aws-sdk/*`, `google-auth-library`, `gcp-metadata`, `openai`, `ws@8.23.1`, `undici@8.12.4` and `protobufjs@7.6.6`. I found no open advisory for these versions.
  - **This was not an exhaustive audit.** Run `cargo audit` and `npm audit`.
  - **Could not check** whether `pi-telemetry` sends anything by default. If it does, it sends from inside the sandbox.
- **N2. Errors and logs** (confirmed in `error.rs` and the tracing calls I read).
  - Store errors map to `unavailable` with no detail. Internal errors give a generic message.
  - No token, key or URL with credentials is logged.
  - One minor exception: a reqwest error on the job-log redirect may carry the presigned GitHub URL in a log line.
- **N3. `scripts/dev-up.sh`.** It starts the control plane on all interfaces, with the no-isolation local provider and a fixed fake-auth password. On a laptop on shared Wi-Fi, others can run commands on the host. **Fix:** bind 127.0.0.1 in development.
- **N4. Thread deleted mid-flight** (confirmed by reading the paths).
  - Webhook: `apply_ci_failure` skips `deleting` threads.
  - Terminal and client socket: `authorize` fails once the state leaves admitted states, and the socket is closed.
  - Live view: the signed preview URL lives until Daytona destroys the machine; that is Daytona-side and could not be checked.
  - Upload: a capsule PUT in flight can land after its rows are gone. That is an object that only a prefix sweep would find (see M4).
- **N5.** Tool output in events keeps the first 8 KiB and the last 24 KiB. A long output can hide its middle from the audit log.
- **N6.** `ensure_user` caches seen users in memory (`core.rs:421`). Account deletion must clear it (below).

### Design review: `DELETE /v1/me` as written

Contracts: client-protocol.md 240-264; data-model.md 342-365. Being built now; not findings.

1. **Order.** Secrets, the GitHub link and devices are deleted only after every thread is gone. One machine that will not destroy keeps the user's secrets in the database, and their GitHub link usable, indefinitely. Delete `user_secrets`, `github_*` and `devices` in step 1, with the `account_deletions` insert. Running daemons of deleting threads must then be refused `secrets.list` and `git.credential`.
2. **The `seen_users` cache** (`core.rs:421`) must be cleared, or the user is never re-created after re-sign-in on that process.
3. **After step 4 removes the `account_deletions` row**, the user's access token is still valid for up to 1 h:
   - with the admin key, `ensure_user` hits a foreign-key failure on a deleted `auth.users` row and returns errors;
   - without it, any request silently re-creates the account.
   Keep the tombstone at least as long as a token lives, or check `iat` against the deletion time.
4. **Objects.** Add a final step that lists and deletes the user's capsule and artifact prefixes, so anything a lost write left behind goes too (M4, N4).
5. **No recent-authentication requirement** (L6).
6. **What "deleted" covers.** The contract should say what is not deleted: control-plane logs, the model provider's retention, Daytona's retention of destroyed sandboxes, and GitHub. It mentions only GitHub.

### Design review: the request limit as written

Contract: client-protocol.md 48-58.

1. **"Address" is undefined behind Railway's proxy.** The peer address is the proxy for every client, so one bucket serves everyone. A naive `X-Forwarded-For` is spoofable. Name the header and the number of trusted hops.
2. **Proxy and daemon routes.** It is ambiguous whether `/v1/proxy`, `/v1/git` and `/v1/daemon/ws` count as "no valid token" routes: they carry Nanode tokens, not Supabase ones. Many sandboxes behind Daytona's shared egress address would share 5/s. Say they are exempt, or limit them per thread.
3. **WebSocket frames are not counted.** The client socket's operations (`send`, `term.open`, `subscribe`) are the main write path, and they stay unlimited. Add a per-socket operation rate.
4. **The per-address map can grow without bound** (IPv6 rotation). Key on /64 and evict idle entries.
5. **Limits are per process and reset on restart.** That is fine for one instance. Say so.

### Being built by others (one line each)

- **Account deletion:** reviewed above.
- **Request limit:** reviewed above.
- **`--check-config`:** must never print a value. Its test should grep its output for each variable's value.
- **Control Dockerfile:** run as non-root and pin the base by digest (L7).
- **Cron install script:** must give the cron routes more than 30 s (M4, L3).

---

## Part 4. What only a real account can settle, by stakes

1. **Daytona, isolation.**
   - From the `agent` user in a real sandbox, can a request to port 2280 (or 22222, 33333) on loopback or the VM's address run a command? (H2)
   - Does the deployed proxy strip `Authorization` (v0.164.0 or later)?
   - Is each snapshot in `DAYTONA_SNAPSHOTS` of class `linux-vm`? (M1)
2. **Supabase, who can get in.**
   - Are email sign-ups and anonymous sign-ins off? (H1)
   - Is a trigger on `auth.users` allowed from a migration?
   - Does deleting a user in the dashboard fire it?
3. **Supabase Storage.**
   - Is the bucket private?
   - Does it enforce the signed `content-length` and content type on PUT, and refuse unsigned `x-amz-*` headers?
   - Does it honour the signed response disposition?
4. **Daytona, inside the VM.**
   - Do `nft` and `NET_ADMIN` work, and do the metadata addresses match Daytona's?
   - Is a signed preview URL limited to its one port, and does a WebSocket go through it?
   - Do `ptrace_scope`, pseudo-terminals and Chromium's sandbox work?
   - Does `public: false` mean no reachable port?
   - The adapter's other guesses about the API, recorded in the phase reports.
5. **GitHub.**
   - Installation token scopes per repository.
   - Real `workflow_run` fields (`head_repository`, `event`).
   - That the log redirect is https.
   - Rate limits under `repo_access` checks.
   - Default workflow permissions on linked repositories (M2).
6. **Anthropic.**
   - That Pi's real requests pass `check` (betas, thinking, tools).
   - Billing for cancelled calls (budget overshoot).
   - That `server_tool_use` metering matches the bill.
7. **Apple APNs.** Alerts arrive, and carry no agent text in the real payload.

---

## The five things to fix first

1. **Close sign-up (H1).** Add a user allowlist in the `User` extractor and `client_ws`, a NEEDS item to turn off Supabase sign-ups and anonymous sign-ins, and a nonzero default for `NANODE_MAX_SANDBOXES`.
2. **Keep the agent away from Daytona's toolbox (H2).** Add an nft reject for the agent uid to ports 2280, 22222 and 33333 on every address. Narrow the `daytona` sudo rule to the `nanoded` command. Then confirm on a real sandbox.
3. **Call `verify()` at start (M1).** Then the documents' claim is true.
4. **Fix deletion and the sweep together (M4, design review).**
   - Delete secrets and the GitHub link first.
   - Make the `auth.users` trigger mark threads `deleting` instead of deleting the rows.
   - Add a per-user prefix sweep of object storage.
   - Run `sweep` on a schedule that is not cut at 30 s.
5. **Make the git boundary honest (M2, L1).** Record every accepted push as an event. Warn when a linked repository has workflows with write defaults or an unprotected default branch. State in the contracts that only default-branch pushes are enforced (M3).
