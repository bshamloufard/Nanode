# Nanode architecture

How the parts fit and why, for an engineer new to the repository and for
the owner checking the build against [the plan](history/plan/build-plan.md). The
wire formats are in [`contracts/`](contracts/README.md), which win where
these notes differ; [decisions](decisions/README.md) are provisional
until the owner confirms them. Most of it was written on 2026-12-03,
when the backend was finished; the app is described in decision
[0022](decisions/0022-ios-app-architecture.md) and in [ios/](ios/client.md).

## 1. What Nanode is

Nanode is a mobile-first cloud coding agent. Each thread is an agent in a
cloud machine of its own, with a desktop the user can watch and take
over, and it can send back video proof of its work. The client talks only
to one control-plane service; the machine dials out to that service and
accepts no inbound connection from Nanode. An idle thread's machine is
paused, then destroyed, and the thread lives on as a stored capsule that
can rebuild it in a fresh machine on any provider. The plan's six
principles (idle costs almost nothing, fast where the user feels it,
isolated parallel threads, portable state, swappable parts, few
languages) are the test for every choice below. The iOS app is the
client people use; the `nanode` command-line client speaks the same
protocol and came first (decision
[0001](decisions/0001-backend-only-in-the-cloud.md)). What a client must
do is in [ios/client.md](ios/client.md), and for background tasks,
subagents and threads an agent starts (decision
[0026](decisions/0026-background-work.md)) in
[ios/background-work.md](ios/background-work.md).

```
  iOS app (ios/)                      nanode CLI (crates/nanode-cli)
        \                                   /
         \  HTTPS JSON /v1/...  +  one WebSocket /v1/ws
          v                                 v
  +--------------------------------------------------------------------+
  | nanode-control: one process            (crates/nanode-control)     |
  |   REST API . client socket . hub (per-thread fan-out)              |
  |   lifecycle engine + reaper . daemon gateway /v1/daemon/ws         |
  |   capsule and artifact services . push . terminal relay            |
  |   model proxy  /v1/proxy/anthropic/... and /v1/proxy/openai/...    |
  |   git proxy    /v1/git/github/{owner}/{repo}.git/...               |
  +---+-----------+------------+------------+-------------+------------+
      |           |            |            |             |
   Postgres    S3 storage   Supabase     model API     GitHub App
   (Supabase)  (capsules,   Auth JWKS    (real key     (installation
               artifacts)                added here)   tokens, git, PRs)
      .
      .  SandboxProvider trait          (crates/nanode-sandbox)
      .    daytona: Daytona v0 REST and toolbox
      .    local:   process groups on the operator's computer (dev only)
      v
  +--------------------------------------------------------------------+
  | one machine per thread                 (images/sandbox/Dockerfile) |
  |   nanoded, root            (crates/nanode-daemon)                  |
  |     dials out: daemon socket, model proxy, git proxy, signed URLs  |
  |     serves: model forwarder, MCP tools on 127.0.0.1, daemon.sock   |
  |   Pi 1.7.0 in RPC mode, as the agent user  (harness/)              |
  |     + Nanode's extension                   (extensions/nanode)     |
  |   or Claude Code 2.1.346 (stream-json), for Anthropic's models     |
  |     + Nanode's tools as an MCP server      (decision 0032)         |
  |   desktop on demand: Xvfb, openbox, x11vnc, web bridge             |
  +--------------------------------------------------------------------+
        ^
        |  provider-signed URL for the desktop's web port (live view)
     the client's own viewer
```

Arrows show who opens the connection. The control plane calls the
provider, Postgres, storage, the model API and GitHub; the daemon calls
the control plane; the client calls the control plane and, for the live
view only, the provider's signed URL. Nothing calls into the machine
except the vendor's own control channel, which only the adapter uses.

## 2. Crates and directories

| Path | Owns | Must not know |
|---|---|---|
| `crates/nanode-proto` | The wire contracts as Rust types, with hand-written JSON fixtures that every type round-trips (`fixtures/`). The iOS app decodes the same fixtures in its tests. | Any transport, database or vendor. |
| `crates/nanode-control` | The one service: REST API (`api.rs`), client socket (`client_ws.rs`), fan-out (`hub.rs`), daemon gateway (`daemon_ws.rs`), lifecycle and reaper (`lifecycle.rs`, `store/lifecycle.rs`), model proxy, git proxy, capsule and artifact services, meters and budgets, push, terminal relay, secrets. | A vendor's API shape (only `nanode-sandbox` adapters name a vendor), Pi's protocol, the bytes of a terminal or a capsule. It never takes a thread from a daemon message, only from the token. |
| `crates/nanode-sandbox` | The `SandboxProvider` trait and its adapters: `daytona` (v0) and `local`. | Threads, events, Postgres. An adapter holds configuration and an HTTP client, no hidden state. |
| `crates/nanode-daemon` | `nanoded`: connection and reconnect, the outbox, the harness (Pi, or Claude Code for Anthropic's models) as a child process, the mapping of its events to Nanode's (harness-pi.md, harness-claude-code.md), Nanode's tools as an MCP server for Claude Code (HTTP on loopback, for the running `claude` alone), the forwarder, the local socket, capsule write and restore, the desktop and screen tools, terminals and the shared shell, the metadata firewall, file reads and diffs, secrets, redaction. | Postgres, any model key, any GitHub token, any other thread. It is the only place Pi's and Claude Code's protocols are known. |
| `extensions/nanode` | Nanode's Pi extension in TypeScript: declares tools and forwards each to the daemon's local socket; replaces Pi's `bash` with one that runs in the shared shell (`bash.run`); the `tool_call` hook on `bash`. | Anything but the socket path in `pi-agent/nanode.json`. Logic lives in the daemon. |
| `harness/` | The pinned Pi package and its lockfile. | |
| `crates/nanode-fakes` | Fakes of every vendor, speaking the vendor's wire protocol on a local port (section 12). | Nanode's internals. |
| `crates/nanode-cli` | `nanode`, the reference client of the client protocol: thread log with the `seq`, delta and `rev` rules, reconnects, sign-in, terminals (`term.rs`), secrets, GitHub linking, files and diff. | Anything not in the client protocol. |
| `crates/nanode-e2e` | Starts a whole system inside one test: fresh database, fakes, control plane, real `nanoded`, real Pi, real `nanode` binary. | |
| `crates/nanode-provider-check` | The thirteen-step check any provider must pass ([sandbox-provider.md](contracts/sandbox-provider.md), The provider check). | |
| `ios/` | The iPhone app: `NanodeKit` (a Swift package with no interface: wire types, the event log, sign-in, the API, the socket, the on-device store), `App` (SwiftUI screens over it), `Widget` (the Live Activity), their tests, and `EndToEnd` (the app against the local stack). | Anything not in the client protocol. |
| `supabase/migrations/` | The schema. [data-model.md](contracts/data-model.md) is the intent; the migrations are the fact. `supabase/local/` is a stand-in `auth` schema for plain Postgres. | |
| `images/control/Dockerfile` | The control plane's image: the binary on a distroless base, nothing else. | |
| `images/dev/Dockerfile` | The Linux container in which a Mac runs the whole stack (`scripts/mac-dev-up.sh`). | |
| `images/sandbox/Dockerfile` | The machine image: Ubuntu 24.04, toolchains, Node, the pinned Pi, the extension, the pinned Claude Code (`images/sandbox/claude-code/`), `nanoded`, the desktop programs, Chromium, ffmpeg, nftables; the users `daytona` (may sudo) and `agent` (may not). | |
| `scripts/` | To run it: `setup.sh`, `dev-up.sh` (the whole stack on one machine, every vendor a fake), `mac-dev-up.sh` and `mac-dev-env.sh` (the same on a Mac), `dev-db.sh` (throwaway Postgres), `demo.sh`, `record-demo.sh`. To check it: `check.sh` (what CI's lint job runs), which calls `check-extension.sh`, `check-links.py` and `test-scripts.sh`; `check-readme.sh` (runs the blocks of getting-started.md); `ci/`. To deploy it: `build-control-image.sh`, `build-sandbox-image.sh`, `daytona-snapshot.sh`, `install-cron.sh`. What they share is in `lib/`. | |
| `docs/` | [The index](README.md) says what is law, what is a guide and what is history. | |

## 3. The life of a thread

The states are in [data-model.md](contracts/data-model.md), Thread
lifecycle: `cold`, `waking`, `active`, `pausing`, `warm`, `archiving`,
`failed`, `deleting`. A client that wants only the plan's three states
maps them as client-protocol.md says. Every move is a compare-and-swap
on `(id, state)` in `threads`, and every transitional state has a
deadline, so a control plane that dies mid-move leaves nothing stuck: the
reaper re-drives it from the step the database records (decision
[0009](decisions/0009-lifecycle-engine.md)).

1. **Create.** `POST /v1/threads` with an `id` the client chose, which
   makes creation idempotent. The thread starts `cold` with no capsule;
   `thread.created` is its first event.
2. **Message.** `send` (socket) or `POST …/messages` appends
   `message.user` and acknowledges only after commit. A thread that is
   asleep is woken; the message waits in the log.
3. **Machine.** The wake takes a per-user advisory lock, counts the slots
   the user holds, and either moves the thread to `waking` or marks it
   `waiting_for_slot` (section 8). Waking bumps `threads.generation`,
   writes a `sandboxes` row with key `nanode-{thread_id}-{generation}`,
   and only then calls the provider's `create`, which is idempotent on
   that key. From `warm` it calls `resume` instead (section 7).
4. **Daemon connects.** `start_daemon` writes the boot file on tmpfs and
   starts `nanoded`, which reads and deletes the file, scrubs `NANODE_*`
   from its environment, adds the metadata firewall where asked, and
   dials `/v1/daemon/ws` with the boot token. `hello` and `welcome`
   exchange marks, tokens, configuration and, after a cold wake, the
   capsule to restore. The gateway moves the thread to `active` once the
   daemon is connected and any restore is done (`daemon_ws.rs`,
   `activate`).
5. **Turn.** The control plane sends every input above the daemon's mark.
   The daemon hands each to Pi as a `prompt` and records its fate. A
   Nanode turn is one whole Pi run, from `agent_start` to
   `agent_settled` ([harness-pi.md](contracts/harness-pi.md); decision
   [0010](decisions/0010-pi-pin-and-model-compat.md)). Model calls go
   through the forwarder to the model proxy, which meters each one.
6. **Events.** Each step becomes `item.started`, deltas, `item.completed`;
   the turn ends with `turn.completed`, to which the control plane adds
   the authoritative `usage` from its ledger. The daemon then writes a
   capsule. A push goes out per the user's settings.
7. **Sleep.** With no turn open and no input for `idle_to_warm_secs`
   (default 300), `pausing`: a capsule with reason `pause` (the daemon
   ends the desktop first), the provider pauses the machine, `warm`.
   After `warm_to_cold_secs` (three days), `archiving`: every blob of the
   latest capsule is verified, the machine destroyed, `cold`.
8. **Wake.** A message, a terminal open, a trigger or a pending input
   wakes it again; inputs are delivered in `seq` order.
9. **Archive or delete.** `archived` hides a thread from the default list
   and is not a lifecycle state. `DELETE` moves it to `deleting`; the
   reaper destroys its machines, then its objects, then its rows. Usage
   rows stay, with the thread reference cleared.

Who moves each state, all through the store's compare-and-swap:

| Move | Moved by | Code |
|---|---|---|
| `cold`, `warm`, `failed` to `waking` | an input or `term.open` (`Core::wake`); the reaper, step 1, for pending inputs; the queue when a slot frees (`promote`) | `lifecycle.rs` |
| `waking` to `active` | the daemon gateway, after `hello` and any `restore.done` | `daemon_ws.rs` |
| `active` to `pausing` to `warm` | the reaper, steps 3b and 4 (idle, fair share, unanswered input) | `lifecycle.rs`, `pause` |
| `warm` to `archiving` to `cold` | the reaper, step 5 | `lifecycle.rs`, `archive` |
| any to `waking` again (re-drive) | the reaper, steps 3 and 6 (daemon lost, deadline passed); a revoked session token presented again | `daemon_lost` |
| any to `failed` | too many failed wakes or resumes, a restore of `n` and `n−1` that both failed, an hour of a full provider with an input waiting, an input left untaken for ten minutes | `fail` |
| any to `deleting` | `DELETE /v1/threads/{id}`; the reaper carries it on (step 7) | `delete_thread`, `carry_delete` |

The reaper is an in-process timer while the service is up
(`NANODE_TICK_INTERVAL_SECS`, default 10) and `POST /internal/cron/tick`
(every minute from Supabase Cron, with a shared secret) for when the
host has put the service to sleep. The sweep finds orphan machines by
label, sweeps unreferenced blobs and expired artifact bytes, and deletes
old idempotency rows; the service runs it a minute after start and then
hourly, and `POST /internal/cron/sweep` runs it too, one at a time. The
cron routes start their work and answer 202 at once. The Supabase Cron
jobs are not created by any migration; the deployer runs
`scripts/install-cron.sh` once.

## 4. The event log

A thread's history is an append-only log of **durable events**, numbered
per thread, beside **ephemeral deltas** that carry streamed text and are
never stored (decision
[0002](decisions/0002-durable-events-and-ephemeral-deltas.md)). The
schema, the list of types and the delivery guarantees are in
[events.md](contracts/events.md). The client never sees Pi's protocol.

- **What an event is.** An envelope (`thread_id`, `seq`, `ts`, `type`,
  `turn_id`, `data`). Inputs (`message.user`, `trigger.received`), turn
  and item events, approvals, artifacts, notices, and thread and machine
  state. Each input reaches exactly one recorded fate: it started a turn,
  was consumed into one, or was cancelled.
- **Sequence numbers.** `seq` is assigned in one place, inside the
  transaction that appends: `UPDATE threads SET last_seq = last_seq + 1`
  takes the row lock that makes `seq` gapless and ordered, then the
  `INSERT INTO events`. Fan-out happens after commit, in `seq` order,
  from the in-memory hub; `Core::commit` holds a per-thread lock from the
  append to the publish.
- **Who may write what.** The daemon may append only turn, item, input
  fate, compaction, notice, terminal and desktop events, each checked
  against the open turn. Anything else closes its socket with 4400.
- **Where things are stored.** Events in Postgres (`events`), kept for
  ever for now. Deltas nowhere: the hub keeps the text of each open item
  in memory (the last 256 KiB, 32 KiB for tool output) for the
  `caught_up` snapshot. Large payloads are cut (tool output to 32 KiB in
  an event) or stored as an artifact and referenced. Signed URLs, tokens,
  secret values, terminal bytes and thread-list summaries (`thread.patch`,
  ordered by `rev`) are never events.
- **Replay and resync.** A client subscribes with the last `seq` it
  applied. The server registers the live listener, sends `baseline`,
  replays from Postgres, drains what arrived meanwhile without repeats,
  then sends `caught_up` with the snapshot of open items, terminals and
  desktop. A client applies only `seq = last + 1` and resubscribes on a
  gap. More than 2,000 missing events get `resync` instead
  (`MAX_REPLAY_EVENTS`, `client_ws.rs`), and the client pages with
  `GET …/events`.
- **Deltas.** Coalesced about every 50 ms. A delta carries the character
  offset it starts at; one at or below what a client holds rewinds and
  appends, one beyond is a gap and is ignored. After every `welcome` the
  daemon sends one offset-0 delta per open item, which repairs every
  viewer. `item.completed` always carries the whole item.
- **From the daemon.** The daemon numbers its events with `n` per
  `boot_id` and keeps them in an in-memory outbox (at most 10,000 events
  or 64 MiB, `outbox.rs`) until acknowledged after commit; a resend after
  a reconnect is taken only if `n` is the next one. The fates of inputs
  are also written to `state.json` with the input mark, so a daemon
  process that restarts sends them again.

## 5. The two sockets

| | Client socket | Daemon socket |
|---|---|---|
| Route | `GET /v1/ws?device_id=` | `GET /v1/daemon/ws` |
| Contract | [client-protocol.md](contracts/client-protocol.md), WebSocket | [daemon-protocol.md](contracts/daemon-protocol.md) |
| Auth | Supabase access token, verified against the project's JWKS (`auth.rs`); refreshed in place with `auth`; a bad one is close 4401 after the upgrade completes | Boot token once, then a session token that rotates on every connect (`tokens.rs`: HMAC-signed, `nd1.` prefix); the thread, user and generation come from the token only |
| One per | device (a newer one closes the older with 4409); at most 20 per user (4429) | thread (a newer connection closes the older with 4409) |
| Keepalive | server ping every 20 s, two missed closes | ping every 15 s either way, two missed is dead |
| Carries | the thread list, subscribed threads' events and deltas, terminal frames | events, deltas, `status`, requests both ways, inputs, aborts, tokens, terminal frames |

**Generations.** Each machine a thread gets has a generation, bumped
whenever the control plane creates, replaces or destroys one, and every
daemon token names one. An older generation's token is refused (close
4410; the daemon exits), so a stale or cloned machine cannot speak for
the thread. A revoked session token presented again means two machines
hold the credentials: the generation is bumped and the thread re-driven.
Lifecycle entry points act only if the thread is still on the generation
they saw (decision [0016](decisions/0016-sleep-and-capsule-rules.md),
rule 6).

**What is safe to repeat.** On the client socket and API: thread creation
with the same `id`, `send` with the same `client_msg_id` (the original
`seq` comes back), the same approval decision, `subscribe`, `PUT …/read`.
From the daemon: every request carries a `key` whose result is stored for
24 hours (`daemon_requests`) and replayed, except `secrets.list`, which is
never stored, and `capsule.begin`, which answers fresh URLs; events are
deduplicated by `n`. To the daemon: every request, and `capsule.write`
coalesces. In both directions `term.open` without a `terminal_id` is not
safe: it makes another terminal.

**Backpressure.** Client: over 4 MiB of unsent terminal output is close
4408; terminal input is read only as fast as the machine takes it (a
queue of 16 frames per daemon connection); a frame over its limit is
close 1009. Daemon: 100 events or 1 MiB of delta bytes a second (over
10 s) is close 4429 and a resend; 20 requests a second fail with
`quota_exceeded`; one capsule request per connection at a time. Inside
the machine the daemon stops reading terminals past 1 MiB unsent, drops
(and logs) input past 4 MiB queued for one terminal, and stops reading
Pi, then aborts the run, when its outbox is full. Offline, the daemon
aborts its turn after 90 seconds; the control plane declares it lost
after 120 and closes the turn itself.

## 6. Trust boundaries and where secrets live

The sandbox runs untrusted code and is treated as hostile. Three rules
from the plan are fixed points: model keys never enter a sandbox, there
are no inbound ports, and git credentials are short-lived. One thing
bends the first: a user who connects their Claude plan has its token,
which is no API key but is a credential, handed to Claude Code inside
their own threads' machines (decision
[0032](decisions/0032-claude-plan-through-claude-code.md)). Decision
[0004](decisions/0004-model-calls-through-a-local-forwarder.md) and
items 15 and 20 of decision
[0013](decisions/0013-contract-review-outcomes.md) set the shape.

| Secret | Where it lives | Who sees it |
|---|---|---|
| Users' model accounts: API keys, ChatGPT sign-in tokens, Claude plan tokens (the operator holds no model key of its own, decision [0033](decisions/0033-plans-first-then-the-users-keys.md)) | AES-256-GCM ciphertext in `model_accounts`, key from `SECRETS_ENCRYPTION_KEY(S)`, user id, provider and kind as associated data; a sign-in's PKCE verifier sealed in `chatgpt_sign_ins` for ten minutes (decision [0031](decisions/0031-bring-your-own-model-account.md)) | The model proxy, which adds the user's own key or ChatGPT tokens to their threads' calls; the provider. Never the client after it is sent, never the sandbox, except a Claude plan's token: the daemon's memory and the `claude` process of the user's own threads (decision [0032](decisions/0032-claude-plan-through-claude-code.md)) |
| GitHub App private key, installation tokens | The control plane; installation tokens are minted per use, scoped to one repository, never stored (decision [0012](decisions/0012-hosting-notes.md)) | The git proxy and `pr.open` |
| Storage access keys | The control plane (`objects/`) | Nobody else: the sandbox gets one presigned URL per object, with its size (and media type, for an artifact) signed in |
| Boot token (15 min, single use) | A root-owned file on tmpfs, `/run/nanode/boot.json`, deleted on read | The daemon |
| Session token (24 h, rotated every connect) | Daemon memory and a root-only file | The daemon |
| Proxy and git tokens (15 min, renewed over the daemon's socket when a third is left) | Daemon memory; the git token is also handed to git's credential helper | Proxy token: the forwarder only. Git token: any process in the sandbox, but it reaches only the git proxy |
| User secrets | AES-256-GCM ciphertext in `user_secrets`, key from `SECRETS_ENCRYPTION_KEY(S)`, user id and name as associated data (`secrets.rs`) | The control plane while answering `secrets.list`; the daemon's memory; the environment of Pi and of every terminal; the model provider, when the agent prints one (decision 0019, rule 12) |
| GitHub user token | Nowhere: used for one reading at linking, then dropped | The callback only |
| Linking `state` and link code | Their SHA-256 in `github_link_attempts`, ten minutes | The user's browser and client |
| `GITHUB_WEBHOOK_SECRET`, App client secret | The control plane's environment | The webhook route; the callback's code exchange |
| Client sessions | The client; the control plane sees only the access token, never the refresh token | |
| Live-view URL | The client's viewer, for up to 15 minutes | Whoever holds it |
| `CRON_SHARED_SECRET`, token signing keys | The control plane's environment | |

**How the model proxy keeps the key out.** Pi's `models.json` points at
`http://127.0.0.1:<port>` with the literal dummy key `nanode-dummy-key`.
Claude Code on the user's key gets the same forwarder as
`ANTHROPIC_BASE_URL`, with a dummy bearer token
([harness-claude-code.md](contracts/harness-claude-code.md)); on the
user's Claude plan it talks to Anthropic itself.
The daemon's forwarder (`forwarder.rs`) serves only `POST /v1/messages`
(and Claude Code's `POST /v1/messages/count_tokens`) and, for OpenAI's
models (Pi's `nanode-openai` provider), `POST /v1/responses`,
refuses any request with an `Origin` header (so a page in the sandbox's
browser cannot use it), replaces the key with the current proxy token,
tags the call with the open turn, and sends it to
`/v1/proxy/anthropic/v1/messages` or `/v1/proxy/openai/v1/responses`.
The proxy verifies the token, checks
the thread is `waking`, `active` or `pausing`, refuses a fifth call in
flight, checks the budget and the model against
the allowed models, and only then adds the real credential, always the
thread owner's own: for OpenAI their ChatGPT plan while it is usable,
else their own key (decision 0033; a used-up plan's call is made again
on the key before any of it is sent). It passes on
only listed headers each way and writes one ledger row per call however
it ends. The one body rewrite is decision 0010's thinking-parameter step.

**How git works without a GitHub token.** The agent's git configuration
rewrites `https://github.com/` to the git proxy, with a credential helper
that asks the daemon's socket. The proxy (`git_proxy.rs`) checks the git
token, the thread, that the repository is the thread's, and that the
user may use it now (section 10); for a push it refuses refs outside
`refs/heads/` and lets the default branch move only against an approved
`push_default_branch` approval with the same repository, ref, old and new
commit, used once. Then it adds an installation token and streams. The
extension's hook only warns early; the App's token never asks for the
`workflows` permission, so the agent cannot rewrite CI around the rule.

**Redaction.** Before anything leaves the sandbox the daemon replaces each
exact secret value of at least 8 characters, and each of its own tokens,
with `[redacted:<NAME>]` in events, deltas, the capsule's copy of the
session log, its own log, and `fs.read` and `git.diff` results
(`redact.rs`). A stream sent in pieces holds back an end that could
start a value until the next piece, so a value split across deltas is
scrubbed whole; an old value stays on the list for the daemon's life. It
is best effort: an encoded value, or one printed in part, passes.
Terminal bytes are not scrubbed (decision
[0019](decisions/0019-connectors-rules.md), rule 12). A secret given to
the agent is given to whatever the agent runs.

**Two users in the machine.** The daemon runs as root; Pi and every tool
run as the unprivileged `agent` user, started through `setpriv` with
no-new-privileges, so the agent cannot read the boot or session token
(decision [0015](decisions/0015-two-users-in-the-sandbox.md)). Root never
writes through a path the agent controls (`agentfs.rs`). Where the
provider cannot block cloud metadata addresses (Daytona v0 cannot), the
adapter starts the daemon with `NANODE_FIREWALL=metadata` and the daemon
adds nftables rules before the agent starts, or does not start the agent
(`firewall.rs`). In the same way the adapter names the ports of the
provider's own in-machine services (`NANODE_FIREWALL_CLOSED_PORTS`;
Daytona's toolbox, SSH, web terminal and recording dashboard), and the
daemon refuses the agent's user those ports on every address: by
Daytona's published source those services take commands from anyone
inside the machine and would make the agent root (security pass, H2;
not yet shown or disproved on a real sandbox).

**The desktop and live view.** The control plane never carries pixels:
the daemon's `desktop.start` answers a loopback port and a random path,
the provider exposes that one port, and the URL is built under the path.
The URL is the whole credential (decision
[0018](decisions/0018-screen-rules.md), rule 2), never stored or logged,
and revoked when the desktop stops or the thread leaves `active`.

**Webhooks.** `POST /v1/webhooks/github` believes nothing before the
HMAC-SHA256 signature over the raw body, compared in constant time
([webhooks.md](contracts/webhooks.md)); a CI log reaches the agent only
quoted between random marks (section 10).

What a compromised sandbox can and cannot do, with the agent not root:

| Can | Grounded in |
|---|---|
| Run any program as the agent user, use the network, and spend its own thread's model budget, plus at most four calls in flight past it | decision 0017, rules 6 and 7 |
| Read the user's secrets from its environment | decision 0019, rule 12 |
| Use the git token to fetch, and push non-default branches, of its own thread's repository | daemon-protocol.md, Git |
| See whatever the user types into the live view or any terminal, and change how the terminals' shell behaves | decision 0018, rule 1; decision 0019, rule 10 |
| Print into a later agent command's output from a program left running | harness-pi.md, The shared shell |
| Write to its own recording file until the daemon takes it back | phase 5 report, gap 6 |

| Cannot | Grounded in |
|---|---|
| Read the model key or any GitHub token: neither is in the machine | contracts README, Secrets |
| Push the default branch without the user's approval, push a tag, or change CI workflows | daemon-protocol.md, Git; phase 1 report |
| Speak for another thread, or for its own thread after the machine is replaced | token per thread and generation (section 5) |
| Read the boot or session token, or write events except through the harness | decision 0015 |
| Reach cloud metadata addresses | sandbox-provider.md, Network policy |
| Keep its machine running without user input, or open a turn no input is owed | decision 0017, rule 4 |
| Run more machines than the user's cap, or store past the per-thread quotas | data-model.md; daemon-protocol.md, Quotas |

If the owner gives the agent root (item 6 of
[NEEDS_FROM_OWNER.md](../NEEDS_FROM_OWNER.md)), the fourth "cannot" row
goes. Whether a process in a Daytona machine can reach Daytona's toolbox
without credentials, and so become root anyway, is not yet known.

## 7. Sleep and the capsule

The capsule is the thread's portable memory and the source of truth for a
cold thread ([capsule.md](contracts/capsule.md); decision
[0005](decisions/0005-content-addressed-capsule.md)).

**What is saved.** The Pi session log (redacted, and in segments, so that a
turn uploads its end only; decision
[0038](decisions/0038-session-log-in-segments.md)), per repository a git
bundle with the commits since the base plus two work-in-progress commits
(the index, and tracked files as on disk), untracked files under a cap,
loose files outside any repository, the environment recipe (base image,
setup script, installed packages, steps the agent recorded with
`record_setup_step`), the agent's `notes.md`, and a manifest with
checksums, sizes, the `seq` and the input mark at capture.

**What is not.** Secrets (no environment variable is read in; `.env*`,
keys and credential files are denied), ignored files, caches and build
output, stashes, other branches, submodule contents, LFS objects, files
over the caps; each is listed in `omitted`. Running processes, the
desktop and terminals are not carried: a terminal survives `warm` only,
and only where the pause keeps memory (not on a Daytona container,
which is stopped).

**How it is written.** At the end of every turn, before every pause, and
every 10 minutes of a long turn. Parts are stored under their SHA-256;
the daemon uploads only the ones storage lacks, through presigned URLs
bound to one key and size, then commits the manifest. The control plane
takes sizes from storage, assigns `n` and keeps the two newest manifests.

**How restore falls back.**

1. From `warm`, `resume` the paused machine. `Memory`: the processes
   survived and the daemon reconnects by itself. `Restarted`: the adapter
   started the daemon again (always so for a Daytona container, whose
   pause is a stop: the disk is kept, the processes are not). `NotFound`, or no daemon in time: restore
   from the capsule as if cold.
2. From `cold`, create a machine and offer the restore in every `welcome`
   until `restore.done`. Workspace and session first, then `restore.done`,
   then the environment recipe in the background as the agent user.
3. A restore of `n` that fails is retried with `n − 1` on a new machine,
   with the notice `restored_older_capsule`; if that fails too, the
   thread is `failed`.

**The rule behind it** (decision 0016): a machine holding the only copy
of a user's work is never destroyed. A blob that fails verification marks
the capsule stale and asks for a `repair` write, backing off to 24 hours;
an incomplete capsule keeps the thread warm; a failed resume of such a
machine keeps it and retries. Such a thread can hold a paused machine,
billed for its disk, until someone looks.

## 8. Many threads

Each thread owns its machine and capsule; nothing is shared between
threads. Decision [0017](decisions/0017-many-threads-rules.md) adds the
principle that nothing a sandbox does can cost its user, another user or
the operator more than the limits say.

| What bounds a user | Default | Where |
|---|---|---|
| Machines at once (`max_active_threads`) | 5; a user may set up to `NANODE_MAX_ACTIVE_THREADS_LIMIT` (20) | `user_settings`, `config.rs` |
| Machines for the whole service | `NANODE_MAX_SANDBOXES`, default 20, 0 for none; at the cap a thread waits | `config.rs` |
| Thread and monthly budgets | 0 (none); model, machine and storage cost count | `backend.rs`, `check_budget_at` |
| Model calls in flight per thread | 4; a fifth is 429 and Pi retries | `Tunables::model_calls_per_thread` |
| Turn length | `max_turn_secs` 7,200; 15 minutes with no activity | events.md, guarantee 6 |
| Per-thread storage | 512 MiB per artifact, 5 GiB per thread; 2 GiB per capsule | daemon-protocol.md, Quotas |
| Live views | 2 per thread, 6 requests a minute per user | `desktop.rs` |
| Push | 10 devices, 32 queued, one in flight, about one a second after five | decision 0017, rule 10 |
| Terminals | 8 channels per socket, 16 attaches per thread, 8 user terminals per machine | `terminals.rs`; daemon-protocol.md |
| Secrets | 100 per user, 64 KiB each, 256 KiB together | `secrets.rs` |
| GitHub | `install-url` 6 a minute; 20 watches per thread; 3 CI triggers per branch between user messages | `github/link.rs`, webhooks.md |

**A slot is a running machine:** a thread `waking`, `active` or
`pausing`, or with a machine neither paused nor destroyed. Both caps
count it under a per-user advisory lock (and a service-wide one). A
thread without a slot sets `waiting_for_slot_at` and starts by itself
when one frees: inputs first, then repairs, oldest first; under the
service-wide cap the user holding the fewest slots goes next, and an
idle thread of a user above their share pauses after 60 seconds. A full
provider (`Capacity`) is waited for, 15 seconds doubling to 5 minutes; a
wake with an input fails after an hour, and nothing is destroyed.

**Meters and spend records.** `usage_ledger` gets a `model` row per call
(priced from the built-in table or `PRICING_TABLE_PATH`, tagged with the
turn), `sandbox` rows per state span at the provider's rates
(`NANODE_RATES_FILE` overrides; spans cut at month boundaries by the
database's clock), and `storage` rows; each bumps the totals on
`threads` in the same transaction. A call cut short is charged an
estimate, marked `estimated`. Budgets are checked before each call.

## 9. The screen

As built in phase 5 ([phase-5 report](history/reports/phase-5.md); decision
0018):

- **Desktop on demand.** Nothing of the screen runs until a live-view
  request or one of the agent's screen tools asks. Then the daemon starts,
  as the agent user, Xvfb, openbox, x11vnc on loopback (view-only while
  the agent holds control) and `nanoded desktop-bridge`, which serves
  noVNC and RFB over WebSocket under the random path (`desktop.rs`). A
  pause ends all of it before the capsule is written, and nothing starts
  it again until the machine runs again. A daemon that starts ends what
  an earlier one left.
- **Never a bare screen to a viewer.** A desktop with no window on it is
  the bare X root: black but for the pointer, which looks broken and
  leaves a user in control nothing to drive. So when a live view's
  `desktop.start` finds no window (openbox's `_NET_CLIENT_LIST` is
  empty), the browser opens before the answer (at most 15 s), on the
  page it showed when the daemon last put it away (a pause, a desktop
  stop, a daemon exit; kept in root's `run/browser.page`), else on a
  blank page. A page the agent closed with `browser_close` is not shown
  again, nor an address `browser_open` would refuse. A screen with any
  window on it is left alone. The agent's own tools start no browser
  this way. The `nanode` skill tells the agent to finish with what it
  built open on the screen, served and opened with `browser_open`; a
  page served from the machine shows the browser's error after a pause,
  because the pause ended its server too.
- **Tools.** `browser_*` drives one visible Chromium over the DevTools
  protocol by element reference; `screen_*` is the pixel fallback;
  `record_screen` records H.264 MP4 with the daemon's own ffmpeg (capped
  at five minutes and 256 MiB), checks it is an MP4 with its index, and
  publishes it as a video artifact. A recording needs an open run and is
  discarded if the run ends without a stop.
- **Live view and control.** `POST …/desktop/live-view` returns a
  provider-signed URL (`novnc_page` on Daytona), 15 minutes by default.
  `POST …/desktop/control` with `user` makes x11vnc take input and makes
  the agent's input tools answer `user_has_control`. Control returns to
  the agent when the last live view ends and whenever the desktop stops.
  Taking control hides nothing from the agent and does not stop it.
- **Artifacts and proof.** Up through a signed PUT for one key, size and
  media type; down through a five-minute signed GET, always as an
  attachment of a type no browser runs. A video's bytes expire after 30
  days; the event remains. A video or pull request sends a push.

## 10. Terminals, files, GitHub and webhooks (phase 6)

Built to client-protocol.md, daemon-protocol.md, harness-pi.md,
webhooks.md and decision [0019](decisions/0019-connectors-rules.md),
reviewed, and the review fixes joined ([fix
decisions](history/reports/phase-6/fix-decisions.md); S and C below are its
findings). Migrations `20261207000000_secrets.sql` and
`20261207100000_github_links.sql` hold the tables.

**Terminals** (`terminals.rs`; daemon `term.rs`). A shell in a
pseudo-terminal, as the agent user, with the user's secrets in its
environment; it outlives every attach, but not a daemon restart or a
restore. The control plane maps daemon attach numbers to client channels
and relays frames with only the header rewritten; the bytes live only in
the machine's 256 KiB scrollback per terminal, replayed to each attach.
`term.open` wakes the thread and waits up to 90 seconds on the hub's
notice. Only output to an attach, or input, counts as activity (rules 9
to 11). Every terminal runs as the agent's user, which clients must say
(S4; NEEDS item 15), and the client's emulator must answer no query
(S8).

**The shared shell** (daemon `term/agent.rs`, `term/shell.rs`). The
extension's `bash` calls `bash.run`, which types the command into the
`agent` terminal through a key binding. The shell's start-up file reads
a per-terminal value from a descriptor and closes it, so the value is in
no process's environment; each command also carries a value made for it
alone, and the end-of-command mark (an OSC 6973 sequence) must carry
both (S5). The daemon's commands run with job control off (`set +m`, as
under `bash -c`); the hooks turn it back on and are put back if
something replaced `PROMPT_COMMAND` (C4). An incomplete command fails at
once with status 2 (C2), an empty one exits 0, and one sent while the
user runs a program there fails after 10 seconds with `terminal_busy`.
A left-over background program can still print into a later command's
output: the output is what the terminal showed.

**Files and diff** (`files.rs`; daemon `workspace.rs`). Run as the agent
user, confined to the workspace, redacted: at most 2,000 entries,
256 KiB of a file's text, 1 MiB of diff per repository. git runs with
every way a repository could start a program turned off, on a copy of
the index removed however the diff ends (C9). The control plane waits
10 seconds for a file and 65 for a diff (the daemon's 60 and a margin),
whose route is cut at 90 seconds instead of the API's 30.

**Secrets** (`secrets.rs` in both crates). AES-256-GCM under the newest
key of the ring, user id and name as associated data; at most 100 per
user, 64 KiB each, 256 KiB together, since they travel in an environment
(S9). Reserved names are refused by the control plane and dropped by the
daemon. `secrets.changed` goes out only on a change (C11) and the daemon
asks again (C1): new terminals and the scrubber get the value at once,
the agent at its next machine start.

**GitHub linking** (`github/link.rs`, `oauth.rs`, `pages.rs`).
`install-url` (6 a minute per user) stores the SHA-256 of a random
`state` for ten minutes. The callback uses it up, exchanges GitHub's
code for a user token, reads as that user the repositories they can
push to (answers size-capped), drops the token, and answers a page (no
script, not frameable, not cached) naming the account and repositories
and showing a **link code**. Nothing in a browser links: the signed-in
client sends the code to `POST /v1/github/link`, which writes the link
only for the user the `state` was made for. The first design, a
one-button page on Nanode's address, could be phished (S3; rule 2). With
`NANODE_APP_LINK_URL` set the page also links to that address with
`code=` added. **Access is checked at use** (`github/access.rs`): at
thread creation (after the id check, S7), on every git proxy request
and pull request, and before a CI trigger, the repository must be in the
user's linked set, under the installation it was linked through, and
GitHub must give the linked account (by user id) `write` or `admin`. A
yes is kept five minutes, a no 30 seconds, a failure never (rule 3).

**Webhooks and CI** (`webhooks.rs`, `triggers.rs`). Signature over the
raw body first; the delivery id makes a delivery act once; the answer
comes before any GitHub call, and the work left is kept in
`webhook_deliveries.work` for the tick. A push accepted through the git
proxy writes or moves a watch (20 per thread), whose commit only moves
forward (C13). A `workflow_run` counts only when its head repository is
the repository itself and its `event` is `push` or `pull_request` (S1):
a fork's pull request and hand-started or scheduled runs wake nothing,
nor do runs for another commit or installation, or on an archived
thread. Failures one to three become `trigger.received` (`github_ci`),
the fourth one `ci_trigger_limit` notice, later ones nothing; a passing
run changes nothing and only a user message resets the count (S2; rule
7). The trigger quotes the last 8 KiB of the first failed job's log
(read to its end, up to 20 MiB, over `https` unless the API itself is
`http`, as the fake's is) between two lines carrying 16 random hex
digits made for that trigger, with control and format characters and
line separators removed, so the log cannot close the quote (S6; rule 6).

## 11. Who may use it, and what is enforced (phase 7)

Phase 7 was a pass over the plan's security list
([security pass](history/reports/phase-7/security-pass.md)), an independent
[review](history/reports/phase-7/review.md) of the code it added, and the fixes
([decisions](history/reports/phase-7/fix-decisions.md)). The rules are decision
[0020](decisions/0020-who-may-use-it-and-what-is-enforced.md).

**Who may use the service.** A valid Supabase token is not enough.
`NANODE_ALLOWED_USERS` (required; emails, user ids, or `*`) is checked
wherever a user's token is accepted (`auth.rs`, `AllowedUsers`): the HTTP
extractors, the client socket and its `auth` op. Anyone else, and every
anonymous sign-in, gets 403 `not_allowed` or close code 4403 before
anything is read or stored for them. The provider's `verify()` runs at
start, so a Daytona snapshot that is not of the class
`DAYTONA_SANDBOX_CLASS` asks for stops the service: agents never run in
containers when VMs were asked for, nor the other way round. The class is
`linux-vm` by default; `container` (decision
[0021](decisions/0021-daytona-container-sandboxes.md)) gives up the VM's
own kernel: the machines share the host's, so a fault in that kernel or in
Daytona's container runtime is a way out that a VM does not offer. A
container cannot pause, so it is stopped instead and its daemon started
again on wake.

**The request limit** (`rate.rs`). A token bucket per user (20 a second,
bursts of 200) over every HTTP request, the socket upgrade and each JSON
message on a socket; per network address (5 a second, bursts of 50) for
requests without a valid or allowed token. Kept in memory. Not limited:
`/healthz`, the webhook (its signature), the cron routes (their secret)
and what a thread's machine calls. Behind a proxy the address comes from
`X-Forwarded-For`, counted from the right by `NANODE_TRUSTED_PROXY_HOPS`.

**Deleting an account** (`account.rs`, `store/accounts.rs`).
`DELETE /v1/me` needs a token issued in the last five minutes. In one
transaction it writes the `account_deletions` row, deletes the user's
secrets, GitHub link and devices, and moves every thread to `deleting`;
from then on the user's token is refused everywhere (409
`account_deleting`, 4403). The reaper finishes in the background: the
threads (machines, then objects, then rows), every object left under the
user's prefixes, the settings, the user's id on usage rows, and last the
sign-in user when the service holds `SUPABASE_SECRET_KEY`. Deleting a
user in Supabase's dashboard takes the same path through a trigger on
`auth.users`. The row stays seven days so that an old token cannot bring
the account back.

**What is enforced and what is the agent's word.** The control plane
enforces: no API key of a model provider in the sandbox (a connected
Claude plan's token is there, section 6); a thread's tokens reach only its
own thread; pushes go only to branches of the thread's repository, and
the default branch moves only against an approval with the same
repository, ref and commits, once; every accepted push is recorded by
the control plane as a `git.pushed` event the agent cannot write or
suppress. It does **not** enforce "deploying or spending money needs
approval": approvals of kind `deploy`, `spend` and `other` exist because
the agent is told to ask, and an agent holding a deploy token in its
secrets can act without asking. A branch the agent pushes runs the
repository's CI like any branch. The operator's guard there is GitHub's
own (branch protection, read-only workflow tokens); the owner's list has
both.

**The provider's services inside the machine.** Daytona runs a toolbox
in every sandbox that executes commands for whoever reaches it. The
adapter names its ports (`AGENT_CLOSED_PORTS`) and the daemon's firewall
refuses them to the agent's user on every address, reads its rules again
every 30 seconds, and stops the agent when they cannot be kept
(`firewall.rs`). Whether that closes every route on real Daytona is not
known (owner's list, items 11 and 19).

**Configuration.** `config/vars.rs` is the one list of every variable
the control plane reads; `--check-config` reports on each feature from
it without printing a value, and tests hold the list, the reading code
and `.env.example` to each other. `scripts/setup.sh` is the one command:
with no `.env` it starts the whole system on fakes; with one it checks
it and starts against the real services.

## 12. What is fake and what is real

Every vendor has a fake in
`crates/nanode-fakes` that speaks the vendor's wire protocol on a local
port, so the production code path is the one under test (decision
[0006](decisions/0006-fakes-and-the-local-provider.md)).

| Vendor | Fake |
|---|---|
| Model provider | Messages API whose answers are scripted inside the prompt (`anthropic.rs`), with deterministic usage |
| Supabase Auth | Token endpoint and JWKS with real signed tokens (`supabase_auth.rs`) |
| Object storage | S3 that checks signatures, sizes and expiry (`s3.rs`) |
| Sandbox vendor | Daytona's REST and toolbox surface, backed by local processes (`daytona.rs`, `nanode-fake-daytona`) |
| GitHub | REST, the App's token routes, git over HTTP with real repositories, pull requests, the install and authorise pages (a browser is known by a cookie), CI runs with job logs, and signed webhooks (`github.rs`, `github/`) |
| APNs | HTTP/2 push endpoint that checks the provider token, topic and payload (`apns.rs`) |

Postgres is real in every test: a local server, one database per test.
The control plane, the daemon, Pi 1.7.0, git and, in phase 5, the X
display, VNC, Chromium and ffmpeg are the real programs. The `local`
provider runs the real daemon as a process group with no isolation; the
control plane refuses it unless `NANODE_ALLOW_INSECURE_LOCAL_PROVIDER=1`.

Which tests run only against fakes:

- Every end-to-end test (`crates/nanode-e2e/tests/`): fakes for every vendor and the local provider.
- The provider check: against the local provider and, through the
  Daytona adapter, against the fake Daytona with `--simulated`.
- The control plane's and daemon's integration tests, against fakes or an
  in-memory object store.

Since 2026-12-04 the service has also run on real Supabase, Railway,
Daytona (container sandboxes) and Anthropic accounts. That was by hand,
not in a test: [the report](history/reports/real-services-2026-12-04.md)
says what ran, what it found and what had not run yet. One test drives a
real Daytona account and is ignored by default
(`crates/nanode-sandbox/tests/daytona_real.rs`). Each phase report lists
what a real account must confirm; the phase 0 report alone lists 34
guesses the fake Daytona encodes.

What a deployer must supply is in
[NEEDS_FROM_OWNER.md](../NEEDS_FROM_OWNER.md) (accounts, keys, the
Daytona snapshot, the GitHub App's settings, the decisions still open)
and [`.env.example`](../.env.example) (every setting, no real value).
Besides those, the control plane reads `NANODE_MAX_SANDBOXES`,
`NANODE_MAX_ACTIVE_THREADS_LIMIT`, `NANODE_RATES_FILE` and
`NANODE_TICK_INTERVAL_SECS` (`config.rs`); `.env.example` lists every
variable and `nanode-control --check-config` reports on them. The
deployer also creates the Supabase Cron jobs for the tick and the sweep
with `scripts/install-cron.sh`. The control plane's image is
`images/control/Dockerfile`, built and checked with
`scripts/build-control-image.sh`; the sandbox image is built with
`scripts/build-sandbox-image.sh`.

## 13. Known gaps and deliberate limits

From the phase reports and decisions; none hides a failing test.

**Not yet verified against real services** (as of phase 7; the report of
2026-12-04 above settles some of these)

- Pi's request shapes against the real model API, and the proxy's
  thinking-parameter step (decision 0010; harness-pi.md, Not yet
  verified).
- Daytona: 34 guesses (phase 0 report), the toolbox question of decision
  0015, whether the daemon may add nftables rules there, whether Chromium's
  own sandbox starts, whether the signed preview URL carries a WebSocket.
- Supabase: triggers on `auth.users` from a migration, the control
  plane's role locking `auth.users` rows, Storage enforcing a signed
  `content-length` and media type.
- What the model provider bills for an answer the client stops reading;
  estimated rows exist so a real bill can be compared.

**Deliberate limits**

- One control-plane process; fan-out, push queues, live views and
  terminal attaches are in memory and lost on restart.
- The agent is not root, so it cannot `apt-get install`, and recipe steps
  that need root fail on restore (NEEDS item 6).
- Taking control of the desktop is not private from the agent (NEEDS
  item 10). Chromium falls back to `--no-sandbox` where its own sandbox
  cannot start.
- A secret reaches every thread of its user; terminals are not
  scrubbed and run as the agent's user (NEEDS item 15); stored secrets
  are not sealed again under a newer key.
- Events are kept for ever; one repository per thread.
- The request limit is per process and in memory; an account deletion
  shows no progress and cannot be undone.
- Only a default-branch push is an enforced approval (section 11).
- A budget can be passed by the calls in flight; a thread over budget is
  not paused early.
- A turn lost with its machine can run twice after a restore (events.md,
  guarantee 12); a lost machine loses the work since its last capsule.
- A re-drive after a lost daemon can run two machines under one slot
  until the old one is destroyed.

**Known rough edges**

- The fixes of phases 4 and 5 were not reviewed a second time; one
  control-plane test failed once under load, unexplained (phase 4 report,
  gap 11).
- Phase 6 leaves open C12 (a late `terminal.closed` can end a new
  attach to the agent's terminal; the client attaches again), C15 (heavy
  terminal traffic both ways may block, suspected, not shown) and S12
  (webhook delivery ids are not signed).
- `GET /v1/usage` does not page; the monthly budget sums the month on
  every model call.
- The daemon's uploads ignore HTTP proxy settings; the image is x86-64
  only; the browser tools do not reach into iframes or handle downloads.

- Phase 7 leaves open: pinning CI actions and base images by digest and
  audit jobs in CI (L7); scrubbing secrets from workspace files in a
  capsule (L4); a warning when a repository with deploy secrets is linked
  (M2); the address table of the request limit can be filled from very
  many IPv6 networks (R1).

Read next: [events.md](contracts/events.md),
[data-model.md](contracts/data-model.md),
[daemon-protocol.md](contracts/daemon-protocol.md), and the phase reports
from [phase 7](history/reports/phase-7.md) back to [phase 0](history/reports/phase-0.md).
