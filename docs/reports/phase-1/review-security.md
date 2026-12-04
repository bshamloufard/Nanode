# Phase 1 security review

Branch `phase-1-walking-skeleton`, at the merge of the control-plane core.
Read-only review. Nothing was built or run in the checkout.

The threat model is the one in `docs/plan/build-plan.md` (Security): the
sandbox is hostile, and every process of the agent user in it may be
attacker-controlled. The two promises held up most closely: model keys never
enter a sandbox, and no GitHub credential enters a sandbox, with a push to the
default branch needing an approval the user gave.

Both promises hold as written in the proxies. The model key and the GitHub
installation token stay in the control plane, and the git proxy's push check is
careful. The worst problem is one level up: any user can attach any repository
the GitHub App can reach, including other users' repositories.

## Findings

| # | Severity | Where | Finding | Status |
|---|---|---|---|---|
| 1 | critical | `crates/nanode-control/src/api.rs:184-206` | Any user can attach any repository the App is installed on, including other users' private repositories | confirmed |
| 2 | high | `crates/nanode-daemon/src/core.rs:1838-1861`, `users.rs:149-174`, `piconfig.rs:31-49` | The root daemon writes and chowns inside directories the agent owns; a symlink race gives the agent root | confirmed code path; reachability suspected |
| 3 | medium | `crates/nanode-control/src/store/approvals.rs:236-255` | A push approval can be used any number of times, at any later time, and is not bound to the old commit | confirmed |
| 4 | medium | `crates/nanode-control/src/git_proxy.rs:479-500` | The default-branch rule can be bypassed through the repository's own CI, and tag pushes need no approval | suspected |
| 5 | medium | `crates/nanode-control/src/hub.rs:173-191`, `daemon_ws.rs:41,577-586` | One sandbox can exhaust the control plane's memory with deltas; there are no byte quotas | confirmed |
| 6 | low | `crates/nanode-control/src/daemon_ws.rs:1008-1031` | `artifact.link` lets the sandbox show any link as a pull request | confirmed |
| 7 | low | `crates/nanode-control/src/model_proxy.rs:366-375` | Every `anthropic-beta` value and request field passes through: unmetered server-side features and account-wide objects | suspected |
| 8 | low | `crates/nanode-control/src/store/sandboxes.rs:150-161` | A saved but unconfirmed session token is discarded; two badly timed crashes look like a cloned machine | confirmed |
| 9 | low | `crates/nanode-daemon/src/users.rs:55-66,131-146` | The privilege drop fails open to root, finds `setpriv` through `PATH`, and does not set no-new-privs | confirmed |
| 10 | low | `crates/nanode-control/src/auth.rs:167-179` | A signing key stays trusted for as long as the process runs, even after Supabase revokes it | confirmed |

Count: 1 critical, 1 high, 3 medium, 5 low.

A separate section below covers tests that claim to cover a defence but would
still pass if the defence were removed.

## Details

### 1. Any user can attach any repository the App can reach (critical, confirmed)

`create_thread` (`api.rs:191`) accepts a repository when
`GitHubApi::accessible` is true. `GitHubClient::accessible`
(`github.rs:397-403`) only asks GitHub whether Nanode's App is installed on
that repository (`GET /repos/{owner}/{repo}/installation` with the App's JWT).
It does not ask whether the installation belongs to the calling user. The
`github_installations` table that would link them (`installation_id`,
`user_id`) exists but nothing reads it.

Attack: user A installs the App on their organisation. User B, any other
Nanode user, creates a thread with `repo: {owner: A-org, name: private-repo}`.
The check passes. B's sandbox clones the private repository through the git
proxy, pushes branches to it, and opens pull requests in it with
`pr.open`, all with Nanode's installation token for A's organisation.
The error text even says "not in any of your GitHub App installations",
which is the rule that is not applied (`client-protocol.md`,
`repo_not_accessible`).

Fix: in `create_thread`, look up the repository's installation id and refuse
unless `github_installations` has that id for this `user_id`. Until linking
exists (a later phase), refuse every repository, or accept only repositories
on an operator-set allowlist. Re-check at wake time too, since an
installation can change hands.

Test gap: `MemGitHub::accessible` (`tests/common/mod.rs:395`) always answers
true, so no test can see this.

### 2. Root writes and chowns inside agent-owned directories (high)

`setup` in the daemon (`core.rs:1838-1861`) runs as root. It writes Pi's
files with `std::fs::write` into `$NANODE_HOME/pi-agent`
(`piconfig.rs:33-48`), then hands `pi-agent` and `pi-sessions` to the agent
with `Runner::chown_tree` (`users.rs:159-174`). After the first set-up the
agent owns both directories and everything in them.

`chown_tree` checks `symlink_metadata` and then calls `nix::unistd::chown`,
which follows symbolic links. Between the check and the chown the agent can
swap a file for a symbolic link to `/etc/passwd` (for example with an atomic
rename-exchange in a tight loop, over thousands of entries to widen the
window). Root then gives `/etc/passwd` to the agent, which makes itself root
and reads the session token. Separately, `std::fs::write` follows a symbolic
link the agent planted (`pi-agent/nanode.json` pointing at
`/etc/nanode/agent-user` or a sudoers file), so root overwrites any file with
Nanode's fixed text. That cannot place chosen content, but it can break the
image (for example `sudo`, which the adapter needs).

Code path confirmed. Reachability is suspected: set-up runs once per daemon
process (`core.rs:462-466`), so the agent needs a new `nanoded` in a machine
it has already used. That happens when a machine is restarted with its disk
(the `restarted` start, and every resume in phase 3), or when anything starts
the daemon again after it dies. On a fresh machine the agent has no files yet.

Fix: never let root act on paths the agent controls. Write Pi's
configuration into a root-owned directory the agent can only read, or run
those writes as the agent user through `Runner::command`. Where root must
change ownership, use `fchownat` with `AT_SYMLINK_NOFOLLOW` (or open with
`O_NOFOLLOW` and `fchown`), and do not walk agent-owned trees on a restart.

### 3. A push approval is reusable and not bound to the old commit (medium, confirmed)

`Store::push_approved` (`approvals.rs:236-255`) accepts any `approved`
approval of the thread whose details match repository, ref and new commit.
The approval is never consumed, does not expire, and is not tied to its turn
once decided (`cancel_turn` only cancels pending ones). The old commit is not
part of the match.

Attack: the user approves "push commit X to main" once. Weeks later, in the
same thread, a prompt-injected agent force-pushes `main` back to X. The git
proxy finds the old approval and forwards the push. Every commit others
pushed to `main` after X is gone from the branch, with no new approval.

The binding itself is right: the proxy checks the repository
(case-insensitive), the exact ref, and the exact new commit, and the proxy
lower-cases commit ids, so a details value in other case fails closed.

Fix: make the approval single use (set a `used_at` in the same statement that
finds it, `UPDATE … WHERE used_at IS NULL … RETURNING`), and either record
the old commit in `details` and match it, or refuse non-fast-forward updates
of the default branch without a separate approval.

### 4. The default-branch rule can be bypassed through CI (medium, suspected)

The proxy checks only updates of `refs/heads/<default branch>`
(`git_proxy.rs:486-489`). Everything else, including tags, is forwarded with
an installation token that has `contents: write` (`github.rs:277`). GitHub
refuses changes to `.github/workflows/` from that token, but existing
workflows still run on the agent's pushes.

Attack: the repository has a workflow on `push` (any branch) or on
`pull_request`, with the default `GITHUB_TOKEN` write permission, which is
common on older repositories. The agent pushes a feature branch that changes
a build script the workflow runs. The workflow's token pushes to `main`, or
the script reads repository secrets. A pushed tag can also start a release or
deploy workflow, and the plan says deploying needs approval.

Not established: what a given repository's settings are. The weakness is
real for repositories whose workflows grant write access to branch pushes.

Fix: require an approval for tag pushes (`refs/tags/*`) as for the default
branch. When a repository is attached, read the default branch's protection
and the Actions workflow permissions through the API, and warn the user (or
refuse) when the default branch can be written by workflows without review.

### 5. One sandbox can exhaust the control plane's memory (medium, confirmed)

Deltas have no rate limit and no size limit beyond the 16 MiB frame
(`daemon_ws.rs:41`, `577-586`). The hub keeps the whole text of every open
item for `caught_up` (`hub.rs:173-191`); only `tool_output` is cut to a
window. Each delta also recounts the characters of the held text, so cost is
quadratic.

Attack: a hostile sandbox opens an item with a valid `item.started` and then
streams 16 MiB `text` deltas as fast as the network allows. The control
plane's memory grows until the process is killed. Every user's sockets,
proxies and wakes go down with it. Events are rate-limited by count only, so
100 events per second of 16 MiB each also reach Postgres.

Fix: cap the held text of every kind (the same window as `tool_output`, or a
hard cap of a few MiB that ends the item), limit delta bytes per second per
connection, lower the frame limit for events, and add a per-thread byte quota
for events. Add these limits to `daemon-protocol.md` (Quotas).

### 6. `artifact.link` can show any link as a pull request (low, confirmed)

`artifact_link` (`daemon_ws.rs:1008-1031`) stores the daemon's `kind`
unchanged, so the sandbox can create an artifact of kind `pull_request`,
which the app shows like one the control plane opened through `pr.open`. The
URL may be plain `http`.

Attack: a prompt-injected agent links "Pull request #12" to a page that looks
like GitHub's sign-in. The user taps it from the app and enters their
password.

Fix: refuse kind `pull_request` in `artifact.link` (only `pr.open` makes
those), require `https`, and let the app mark links the agent supplied.

### 7. Beta features and request fields pass through the model proxy (low, suspected)

The proxy forwards every `anthropic-beta` value (`model_proxy.rs:373-375`)
and every request field except the model checks (`request.rs:79-93`). All
threads of all users share one provider account.

Risk: the sandbox can turn on server-side features whose cost is not in the
usage the meter reads (for example code-execution container time), and can
name account-wide objects (uploaded files, containers, skills) by id. An id
from another thread is hard to guess, so this is not a direct leak today.

Not established: which features and objects the production account has.

Fix: allow only the beta values the harness needs, and refuse request fields
that name account-wide objects (`container`, file sources by id,
`mcp_servers`) until a phase needs them.

### 8. A saved but unconfirmed session token is discarded (low, confirmed)

`session_issued` (`sandboxes.rs:150-161`) overwrites `pending_session_jti`
on every `welcome`. Sequence: s1 is current; the daemon connects with s1,
gets s2, saves it, dies before its `status`. It restarts and connects with s2
(accepted as pending), gets s3, and dies before saving s3. It restarts again
and presents s2, which is now neither current nor pending. `check_session`
calls that a revoked token, the generation is bumped, and in phase 1 the
thread ends `failed`. The contract says the token used to connect stays valid
until a confirmation arrives.

Fix: when the presented token is the pending one, promote it to current
before issuing the next pending token.

### 9. The privilege drop fails open and leans on `PATH` (low, confirmed)

- With no `NANODE_AGENT_USER` and no `/etc/nanode/agent-user`, a root daemon
  runs the agent as root with only a warning (`users.rs:57-66`). An image
  that forgets the file loses the boot-file and session-token protection
  silently.
- `setpriv` is found through the root daemon's `PATH` (`users.rs:135`). A
  `PATH` entry the agent can write turns every child start into code running
  as root. `sudo` resets `PATH` by default, so this depends on how the image
  starts the daemon.
- Children do not get no-new-privs, so any setuid binary in the image is
  reachable from the agent.

Fix: make a missing agent user fatal unless an explicit development switch is
set; call `/usr/bin/setpriv` by absolute path; add `--no-new-privs`,
`--inh-caps=-all` and `--bounding-set=-all`.

### 10. Signing keys are never re-read while their `kid` is cached (low, confirmed)

`Verifier::key_for` (`auth.rs:167-179`) fetches the key set only for an
unknown `kid`. A key Supabase removes after a compromise stays trusted until
the process restarts.

Fix: refresh the key set on a timer (for example every ten minutes) and
replace the cached set with what is published.

## Tests that would pass without the defence

- **The default-branch gate in production is untested.** The git proxy's
  approval tests (`git_proxy/tests.rs:523-627`) run against `MemBackend`
  (`model_proxy/test_support.rs:78-92`). `Store::push_approved`, the SQL that
  decides in production, has no test. Deleting `decision = 'approved'` or the
  `new_sha` condition from it fails nothing.
- **Proxy authorisation in production is untested.** The model and git proxy
  tests for wrong generation, wrong thread and stopped thread use
  `MemBackend::authorize`. `StoreBackend::authorize` (`backend.rs:32-55`) is
  never called by a test. Deleting its generation or user check fails nothing.
- **Repository ownership is untested** (finding 1): the fake answers
  `accessible` with true for every repository.
- **The agent-user file test** (`users.rs:222-244`) skips itself unless the
  tests run as root, so in CI it proves nothing.
- Another user's thread is tested for reads, messages, abort and subscribe
  (`tests/client.rs:241-284`), not for deciding an approval or `PATCH`. The
  code checks ownership there too (`ops.rs:123`, `api.rs:279`).

These tests would fail if their defence were removed: boot token single use,
revoked session token bumping the generation, stale generation (4410), the
event write allowlist (4400), the forwarder's `Origin` refusal and path
filter, and the pkt-line and gzip head parser cases, including `push-cert`.

## Checked and found sound

- Tokens (`tokens.rs`): HMAC-SHA-256 with separate keys for the daemon and
  proxy families, kind checked after the signature, constant-time compare,
  32-byte minimum key. Admission checks owner, thread state, generation, then
  single use or session state (`daemon_ws.rs:117-175`).
- Model key: added only in `upstream_request`, marked sensitive, never
  logged; client `authorization`, cookies and `x-nanode-*` are not forwarded;
  account-naming response headers and `set-cookie` are stripped; redirects
  are not followed; duplicate top-level keys are refused, so the proxy and
  the provider read the same `model`.
- Git proxy: Basic credentials checked on every route; owner and name
  validated and the upstream path built from the thread's recorded
  repository; only four request headers go upstream; the installation token
  never reaches the client; pushes without `report-status`, signed pushes,
  odd encodings and malformed heads are refused, and a head split across
  gzip members is refused.
- JWT verification: no algorithm confusion (HS256 only with the legacy
  secret, ES256 and RS256 only with a JWKS key whose type matches), `kid`
  required, `exp`, `iss`, `aud` and `sub` required; Supabase's anon and
  service keys fail on `iss` and `sub`.
- Ownership: every HTTP route and socket op goes through `user_thread` or
  `writable_thread`; approvals are decided only by the owner, only to
  `approved` or `denied`, and the daemon can only cancel.
- Daemon-supplied ids: thread, user and generation come from the token;
  `turn_id`, `boot_id`, approval ids and request keys are all scoped to the
  connection's thread.
- Row-level security: on for every table; `anon` has nothing; `authenticated`
  may only select its own rows of seven tables; `sandboxes`, `user_secrets`,
  `daemon_requests` and the rest have no grant. Later migrations must repeat
  the `revoke`, because Supabase grants new `public` tables to both roles by
  default.
- Daemon: the boot file is deleted on read and after every `welcome`;
  `NANODE_*` is removed by re-exec; token files are 0600 in a 0711 directory;
  children get a cleared environment and their own process group; file
  descriptors are close-on-exec; the redactor covers events and deltas; git
  runs as the agent user; repository names are validated server-side and
  `clone` uses `--`; git configuration values are quoted.
- Forwarder: loopback only, one path, `Origin` refused (which also covers DNS
  rebinding from a browser), caller's key and turn header dropped.

## Not reviewed

- Whether a process in a Daytona sandbox can reach the toolbox without
  credentials (decision 0015 leaves this open). If it can, the agent can
  become root regardless of anything above.
- The real Daytona network policy (metadata addresses) and VM class.
- Pi's own behaviour in RPC mode, and the phone app's rendering of approvals
  and artifacts.
