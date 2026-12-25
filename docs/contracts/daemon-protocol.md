# Daemon protocol

How the in-VM daemon (`nanoded`) and the control plane talk. The daemon
always dials out; the sandbox accepts no inbound connection from Nanode.

The sandbox is treated as hostile. Nothing the daemon sends is trusted beyond
"this is what the sandbox for thread T claims": the control plane fixes the
thread from the connection's token, never from a message field.

## Connections

The daemon makes four kinds of outbound HTTPS connection, all to the control
plane's public URL except the last:

| Connection | Purpose | Credential |
|---|---|---|
| WebSocket `GET /v1/daemon/ws` | Control messages, events, terminal bytes | Boot token, then session token |
| `POST /v1/proxy/anthropic/v1/messages` | Anthropic model calls from the harness, through the daemon's forwarder; a query string (Claude Code's `?beta=true`) is accepted and not forwarded | Proxy token |
| `POST /v1/proxy/anthropic/v1/messages/count_tokens` | Anthropic token counts from the harness (Claude Code), through the daemon's forwarder | Proxy token |
| `POST /v1/proxy/openai/v1/responses` | OpenAI model calls from the harness, through the daemon's forwarder | Proxy token |
| `/v1/git/github/{owner}/{repo}.git/…` | Git fetch and push (see [Git](#git)) | Git token |
| Signed blob URLs | Capsule and artifact uploads and downloads | The signature in the URL |

### Tokens

All four are signed by the control plane, name one thread and one sandbox
generation, and expire.

| Token | Lifetime | Use |
|---|---|---|
| Boot token | 15 minutes, **single use** | Delivered in the boot file (below). Opens a WebSocket when the daemon has no valid session token. |
| Session token | 24 hours | Returned in every `welcome`. Reopens the WebSocket after a drop. Kept in daemon memory and in a root-only file (`$NANODE_HOME/run/session_token`, mode 0600, owner root) so a restarted daemon can reconnect. |
| Proxy token | 15 minutes | Returned in `welcome`, refreshed by a `token` message before it expires (the control plane sends a new pair when a third of the lifetime is left). Authorises model calls for this thread only. |
| Git token | 15 minutes | Returned in `welcome`, refreshed together with the proxy token. Authorises the git proxy for this thread's repository only. |

Rules:

- The daemon presents the boot or session token on the WebSocket upgrade as
  `Authorization: Bearer <token>`, and the proxy token the same way on model
  calls. No token ever travels in a URL.
- The control plane accepts a daemon connection, a model-proxy call or a
  git-proxy call only while the thread is `waking`, `active` or `pausing`.
  Otherwise the WebSocket is closed with 4403 and the proxies answer 403
  `thread_not_running`.
- A token for an older generation of the thread's sandbox is refused (close
  4410), so a stale or cloned VM cannot speak for the thread. When the
  control plane destroys or replaces a sandbox it bumps the generation.
- The boot token is spent when the control plane sends the `welcome`, not
  when the socket opens. A connection closed before its `welcome` (1011
  when the restore plan cannot be built, for example) leaves it unspent,
  and the daemon retries with the same boot token, which it keeps in
  memory until a `welcome` arrives.
- The session token rotates on every connect: each `welcome` carries a new
  one. The daemon writes the new token to its file before it acts on
  anything else in `welcome`, and its first message after that (a `status`)
  confirms the save. The token used to connect is revoked when that
  confirmation arrives, not before, so a daemon that dies between `welcome`
  and the save can still reconnect with the old one; such a connection
  replaces the unconfirmed one (4409) and the token issued to it is
  discarded. Connecting with the unconfirmed token shows the daemon saved
  it, so it becomes the current token then (the older one is revoked) and
  stays valid until the next confirmation. A connection that presents a
  revoked session token means two
  VMs hold the thread's credentials; the control plane bumps the generation,
  closes every connection for the thread with 4410, and re-drives the thread
  (data-model.md).

### Boot file

The daemon runs as root inside the machine: it starts the desktop, manages
terminals and writes the capsule. The harness and the agent's tools run as
the unprivileged agent user, which can read neither the boot file nor the
session-token file.

The boot token never travels in the machine's create environment, its labels
or a command line. The sandbox adapter writes a file on tmpfs,
`/run/nanode/boot.json`, mode 0600, owned by root, which the daemon runs as:

```json
{ "control_url": "https://cp.example", "boot_token": "…", "thread_id": "…" }
```

and starts the daemon as `nanoded --boot-file /run/nanode/boot.json`. The
daemon reads the file, deletes it, and removes every `NANODE_*` variable from
its own environment before it starts anything. A resumed machine gets a
fresh file at the same path (sandbox-provider.md). The daemon deletes any
file at that path after every `welcome`, so a boot token never lies unread
for its whole life. When the control plane
closes the socket with 4401, the daemon reads that path again; if a file is
there it connects with its boot token, which is how a VM paused for longer
than its session token's life gets back in. If no file is there it retries
with backoff. The daemon keeps the control URL beside its session token
(`$NANODE_HOME/run/control_url`), so a restarted daemon that finds no boot
file still knows where to dial.

### Forwarder

The harness never holds a token. It calls a forwarder the daemon serves on
`127.0.0.1`. The forwarder:

- serves only `POST /v1/messages`, which it sends to the control plane's
  `POST /v1/proxy/anthropic/v1/messages`, `POST /v1/messages/count_tokens`,
  which it sends to `POST /v1/proxy/anthropic/v1/messages/count_tokens`,
  and `POST /v1/responses`, which it sends to
  `POST /v1/proxy/openai/v1/responses`, each with its query string; every
  other path is 404;
- refuses with 403 any request that carries an `Origin` header, so a web
  page open in the sandbox's browser cannot use it;
- adds the current proxy token, and `x-nanode-turn: <turn_id>` while a turn
  is open, which the control plane's usage ledger records. A call that
  arrives while a turn is about to open (the daemon has handed the harness
  a prompt and not yet read the harness's start of the run) waits up to 2
  seconds for that turn, so the turn's first call is tagged too; any other
  call is sent at once. A call carries the turn open when it is sent, even
  if the turn closes while it runs;
- on a 401 from the proxy waits up to 60 seconds for a fresh proxy token and
  retries once, and passes the 401 on only if that fails too.

The control plane adds the real model key. The model key never enters the
sandbox.

### Model proxy

Both routes check the same things: the proxy token; at most 4 calls of
the thread in flight; the thread is `waking`, `active` or `pausing`; the
budget; the credential; and the request's `model`, which must be the
thread's and one of the route's provider's allowed models
(`ANTHROPIC_ALLOWED_MODELS`, `OPENAI_ALLOWED_MODELS`). The credential is
always the user's own (decisions 0031 and 0033; client-protocol.md, Model
accounts): the server holds no model key. In order:

1. For OpenAI, the user's ChatGPT plan, when it is connected, accepted
   and not `limited` (or `limited` with its `resets_at` passed).
2. The user's own API key for the provider.
3. Neither: 403 `model_account_missing`, before anything reaches the
   provider. Also when every account the user has for it needs
   connecting again.

While the ChatGPT plan is `limited` and the user has no OpenAI key, a
call is answered with the final usage-limit refusal below, without
reaching OpenAI.

The Anthropic route:

- Its only credential is the user's own Anthropic API key. Calls on the
  Claude plan go from the machine to Anthropic and never reach the proxy
  (decision 0032), so the proxy meters none of them. Without the user's
  key the call is 403 `model_account_missing`.
- Its `anthropic-beta` values are held to `ANTHROPIC_ALLOWED_BETAS`. By
  default that is the betas that only change how Anthropic handles the
  request, whose cost is in the answer's `usage`:
  `interleaved-thinking-2025-05-14` (the one Pi sends),
  `context-1m-2025-08-07`, `effort-2025-11-24`, `extended-cache-ttl-2025-04-11`,
  `context-management-2025-06-27`, `redact-thinking-2026-02-12`,
  `output-300k-2026-03-24`, `structured-outputs-2025-12-15` and
  `token-counting-2024-11-01`. Every other value is dropped, among them
  `oauth-2025-04-20` and the betas that run a model or tool on
  Anthropic's side, another model than the thread's, or a price the meter
  does not know (`dangerous-tool-use-…`, `auto-mode-classifier-…`,
  `advisor-tool-…`, `server-side-fallback-…`, `fallback-credit-…`,
  `web-search-…`, `mcp-servers-…`, `files-api-…`, `tool-search-tool-…`,
  `fast-mode-…`, `task-budgets-…`). The daemon also runs Claude Code with
  `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS=1`.
- The thread's-own-model rule holds for Claude Code as for Pi: the
  daemon sets every Claude Code model slot to the thread's model.

`count_tokens` is checked as a call is (proxy token, thread running,
credential with the rules above, the thread's model) and forwarded on the
same credential to Anthropic's `/v1/messages/count_tokens`. It costs
nothing, so it writes no ledger row, is not held to a budget or to the
calls in flight, and is limited to 120 a minute per thread (429
`rate_limited`, `Retry-After: 60`). A 401 to the user's key marks the
account as for a call.

- Anthropic: the key goes in `x-api-key`. OpenAI: the key, or a ChatGPT
  sign-in's access token, goes in `Authorization: Bearer`; an access token
  with less than 5 minutes left is refreshed first (one refresh per user at
  a time).
- The thread's effort is set in the body: `output_config.effort` for
  Anthropic, `reasoning.effort` for OpenAI. Decision 0010's thinking step
  is Anthropic's.
- An OpenAI call may declare only `function` and `custom` tools, and may
  not ask for `background: true` or a stored `prompt`: OpenAI bills those
  outside the call's token usage, where the meter and the budgets cannot
  see them. Anything else is 400 `invalid_request`.
- A call paid by a ChatGPT plan is made into what a plan accepts: the
  proxy removes `background`, `conversation`, `max_output_tokens`,
  `max_tool_calls`, `metadata`, `moderation`, `multi_agent`,
  `previous_response_id`, `prompt`, `prompt_cache_retention`,
  `safety_identifier`, `service_tier`, `temperature`, `top_logprobs`,
  `top_p`, `truncation` and `user`, and sets `store: false` and
  `stream: true`.
- When the provider refuses the user's own API key (401), or a plan with
  403 `subscription_sharing_user_not_eligible`, the account is marked as
  needing to be connected again and the call is answered 403
  `model_account_missing`; a plan's call first goes on on the user's key
  when there is one, as a used-up plan's does (below). A 401 to a plan's access token marks only that
  token as expired and is answered 503 `unavailable` with `Retry-After: 1`:
  the harness retries, and the retry refreshes the token (a refresh OpenAI
  refuses is what ends the sign-in).
- An account sealed with a key the server no longer has is left as it is
  (it opens again once the key is back) and the call is answered 503
  `unavailable`, logged as an error for the operator. A ChatGPT plan that
  cannot be used just now, for that reason or because OpenAI's sign-in
  server does not answer a refresh, does not stop the call: it runs on
  the user's OpenAI key when that works, and is answered 503 only without
  one.
- Only listed headers pass each way. Nothing that names the account goes
  back to the sandbox (`anthropic-organization-id`, `openai-organization`,
  `openai-project`, cookies).
- Each call writes one ledger row however it ends (data-model.md, Usage),
  with `paid_by`. OpenAI's usage comes from the `response.completed`,
  `response.incomplete` or `response.failed` event (or the JSON answer):
  input tokens less the cached ones, the cached ones as cache reads, and
  output tokens. A call paid by a plan costs 0; one paid by the user's key
  is priced at the provider's list price and counts toward the budgets.
  A plan's call made again on the key (below) writes two rows, the
  plan's (its status, cost 0) and then the key's, both before the call
  stops counting as in flight.

A ChatGPT plan's call whose plan is used up (decision 0033) goes on on
the user's OpenAI key when it can:

- **Recognised** by a 429 whose `error.code` is
  `subscription_sharing_usage_limit_exceeded` or
  `subscription_sharing_workplace_individual_usage_limit_exceeded`, or
  whose `error.type` or `error.code` is `usage_limit_reached` (Codex's);
  or by a `response.failed` event whose `response.error` says the same,
  or an `error` event (its own `code` and `type`, or its `error`'s) that
  does.
  Any other 429 is a rate limit and passes through unchanged.
- **When it resets:** `error.resets_at` (Unix seconds), else
  `error.resets_in_seconds`, else the latest `x-codex-primary-reset-at` /
  `x-codex-secondary-reset-at` of a window at 100% used, else five hours
  from now; kept between one minute and eight days ahead. The plan is
  marked `limited` until then (only if it is still the sign-in the call
  ran on). A later reset already recorded is kept: two windows may run
  out at once.
- **Before anything is sent.** A plan's streamed answer is held back
  until its first `response.*` or `error` event other than
  `response.created`, `response.in_progress` and `response.queued`.
  Those three echo the request's instructions and tools, so they do not
  count against the 64 KiB the hold may read past them; the hold stops
  at 4 MiB in all, and at the stream's end or a read error, which then
  reaches the sandbox as a cut body. If the 429
  or that first event says the plan is used up, nothing of it reaches
  the sandbox: the proxy makes the same call again with the user's key
  (the body as a key call sends it, without the plan's changes) and
  answers with that call's answer, metered `paid_by: user_key`. Later
  calls go straight to the key until the plan's reset time. A call
  whose client has gone is not made again.
- **No key: a final answer.** 429 with `x-should-retry: false` and no
  `Retry-After`, and the body `{"type": "error", "error": {"type":
  "api_error", "code": "usage_limit", "message": "The ChatGPT plan's
  usage limit is reached (subscription_sharing_usage_limit_exceeded)
  until <RFC 3339>, and no OpenAI API key of yours is connected …"}}`
  (or, when the user's key is no longer accepted, "… and OpenAI no
  longer accepts your OpenAI API key …").
  Neither of Pi's retries takes it again (pi-ai 1.7.0): its request
  retry (`isRetryableProviderError`) reads `x-should-retry: false`
  before it looks at the 429, and its turn retry
  (`isRetryableAssistantError`) checks its list of limits not to retry,
  which names `subscription_sharing_usage_limit_exceeded`, before its
  list of retryable errors (which matches 429). The daemon reports the
  turn's error as `usage_limit` from the same code (harness-pi.md,
  Turns), with no change of its own.
- **Found after output began** (a `response.failed` after the first
  output event): too late to call again. The answer passes through as
  sent; the plan is marked `limited` for five hours (no reset time is
  read from the event) when the call's row is written, so the next call
  takes the key.

Encrypted reasoning made under the user's other OpenAI account (decision
0033): Pi replays each earlier reasoning item with its
`encrypted_content`, which OpenAI opens only for the account that made
it. When OpenAI refuses a call's replayed reasoning — 400, or a first
`error` or `response.failed` event, whose error has `code:
invalid_encrypted_content` or a message saying the encrypted content
"could not be verified" — before anything of the answer has reached the
sandbox, the proxy sends the same call once more on the same credential
with every input item of type `reasoning` (or `compaction`) that carries
`encrypted_content` taken out, and the `id` of each `function_call` and
`custom_tool_call` removed. The model loses its hidden reasoning from
earlier turns; the transcript and tool calls stay. The call writes one
ledger row: the refused attempt cost nothing. A call with no such item
to take out passes the refusal through. This holds for any OpenAI call,
plan or key, including a used-up plan's call made again on the key.

## Git

No GitHub token enters the sandbox. A repository-scoped GitHub token cannot
be limited to some branches, so the rule that pushing to the default branch
needs approval is enforced by a git smart-HTTP proxy in the control plane.

| Route | Git operation |
|---|---|
| `GET /v1/git/github/{owner}/{repo}.git/info/refs?service=git-upload-pack` | Fetch: ref advertisement |
| `POST /v1/git/github/{owner}/{repo}.git/git-upload-pack` | Fetch |
| `GET /v1/git/github/{owner}/{repo}.git/info/refs?service=git-receive-pack` | Push: ref advertisement |
| `POST /v1/git/github/{owner}/{repo}.git/git-receive-pack` | Push |

For every request the proxy:

1. Authenticates HTTP Basic with username `x-nanode` and the git token as
   password. Without valid credentials it answers 401 with
   `WWW-Authenticate: Basic realm="nanode"`, which makes git ask its
   credential helper.
2. Checks the thread is `waking`, `active` or `pausing` (else 403
   `thread_not_running`) and that `{owner}/{repo}` is the thread's
   repository, compared case-insensitively (else 404 `repo_not_attached`),
   and that the GitHub App installation GitHub reports for it is linked to
   the thread's user (data-model.md, `github_installations`; else 403
   `repo_not_accessible`). `pr.open` checks the same link.
3. For `git-receive-pack`, reads the ref-update commands at the head of the
   request body (`<old-sha> <new-sha> <ref>` pkt-lines up to the first flush).
   Only branches can be pushed: an update of any ref outside `refs/heads/`
   (a tag, a note, a pull-request ref) is refused as below with
   `ng <ref> ref_not_allowed: only branches can be pushed`.
   For each update of `refs/heads/<default branch>` it needs an `approved`
   approval of this thread with `kind: push_default_branch` and `details`
   equal to `{repo: "<owner>/<repo>", ref, old_sha, new_sha}`, `old_sha`
   being the commit the branch is at now, as the push states it (forty
   zeros when the branch is being created). An approval is used once: the
   proxy marks it used in the same statement that finds it, before anything
   is sent to GitHub, so it cannot authorise a second push, and a push that
   then fails at GitHub needs a new approval. The default branch is
   the one GitHub reports for the repository (`default_branch`), which the
   proxy may cache for five minutes. If any update lacks a matching approval
   the proxy sends nothing to GitHub, reads and discards the rest of the
   body, and answers with a `report-status` that rejects every update as
   `ng <ref> approval_required: pushing to <branch> needs approval
   (push_default_branch)`. Git prints this as a rejected push. A push
   without the `report-status` capability is answered 403 instead. These
   checks (branches only, the old commit, single use) are enforced here; the
   daemon's push hook only warns early, and cannot see a tag created and
   pushed in one command.
4. Adds a GitHub installation token scoped to that one repository and
   streams the request to `https://github.com/{owner}/{repo}.git/…` and the
   answer back, unchanged.

**Configuration in the sandbox.** At start the daemon writes the agent
user's git configuration so that remotes keep their GitHub URLs and the
capsule records the canonical remote (`https://github.com/<owner>/<repo>.git`):

```ini
[url "https://cp.example/v1/git/github/"]
    insteadOf = https://github.com/
    insteadOf = git@github.com:
    insteadOf = ssh://git@github.com/
[credential "https://cp.example/v1/git/github/"]
    helper = "/opt/nanode/bin/nanoded git-credential --socket /var/lib/nanode/run/daemon.sock"
```

The URL is `config.git_proxy_url` from `welcome`. The credential helper asks
the running daemon over its local socket (`$NANODE_HOME/run/daemon.sock`,
method `git.credential`), which answers `username` `x-nanode`, `password`
the current git token and `expires_at`, and answers nothing for any other
host. The helper is given the socket's path on its command line, because
git runs it with none of the daemon's settings. The git token is therefore
readable by processes in the sandbox; it reaches only the git proxy, which
enforces the rules above.

`pr.open` is carried out by the control plane with its own GitHub
credentials. Opening a pull request against the default branch needs no
approval.

## WebSocket framing

Text frames are JSON objects with a `t` field. Binary frames carry terminal
bytes:

```
byte 0      kind: 1 = terminal input (control plane to daemon), 2 = terminal output (daemon to control plane)
bytes 1-4   terminal number, unsigned 32-bit big-endian, from term.open's result
bytes 5-    raw bytes, possibly none
```

Either side sends a WebSocket ping every 15 seconds and treats two missed
pongs as a dead connection. The daemon reconnects with backoff from 0.25
seconds to 10 seconds, with jitter, forever.

## Handshake

```json
→ { "t": "hello", "protocol": 1, "daemon_version": "0.1.0", "boot_id": "…",
    "harness": { "name": "pi", "version": "…" },
    "start": "fresh",
    "last_input_seq": 0, "next_event_n": 1,
    "turn_id": "…",
    "open_approvals": ["…"],
    "capabilities": ["terminals", "desktop", "record"] }
← { "t": "welcome", "protocol": 1, "thread_id": "…",
    "session_token": "…", "proxy_token": "…", "git_token": "…",
    "acked_event_n": 0,
    "closed_turn_id": "…",
    "resolved_approvals": [ { "approval_id": "…", "decision": "approved" } ],
    "abort": { "reason": "user", "through_input_seq": 41 },
    "config": { "harness": "pi", "model": "claude-opus-5-5",
                "models": [ "claude-opus-5-5", "claude-sonnet-5-5", "gpt-6.2-sol" ],
                "model_providers": { "gpt-6.2-sol": "openai" },
                "repo": { }, "limits": { },
                "git_user": { "name": "…", "email": "…" },
                "git_proxy_url": "https://cp.example/v1/git/github/" },
    "restore": { "manifest": { }, "blobs": { "sha256:…": "<signed GET URL>" } } }
```

`hello`:

- `boot_id` is new each time the daemon process starts. It stays the same
  across reconnects and across a VM pause and resume.
- `start` is `fresh` (new VM, nothing restored yet), `resumed` (the same
  daemon process reconnecting, for example after a pause), or `restarted`
  (a new daemon process in a VM that already holds the thread's workspace).
- `last_input_seq` is the daemon's input mark (events.md, guarantee 12).
- `next_event_n` is the `n` of the next durable event the daemon will send.
- `turn_id` is the daemon's open turn, omitted when none is open.
- `open_approvals` lists the approvals the daemon is still waiting on.
- `capabilities` says what this machine can do: `desktop` when every
  program the desktop needs was found, and `record` when the recorder can
  run too. Without `desktop`, every `desktop.*` request answers
  `desktop_unavailable`.

`welcome`:

- `acked_event_n` is the highest `n` the control plane has taken for this
  `boot_id` (0 for a new one). The daemon resends everything above it.
- `closed_turn_id`, when present, is the daemon's open turn, which the
  control plane has already closed. The daemon aborts that run, cancels the
  inputs queued in it (`input.cancelled`, reason `turn_closed`), drops every
  unacknowledged event that carries that `turn_id` except `input.consumed`,
  and numbers the events it still holds from `acked_event_n + 1`. An
  unacknowledged `input.consumed` of that turn is kept and sent without a
  `turn_id`: the harness did take the input, and every input must end with
  an outcome (events.md, guarantee 12).
- `resolved_approvals` gives the decision for each of `open_approvals` that
  was resolved while the daemon was away (including `cancelled`). It is
  always written, possibly empty.
- `abort`, when present, is an abort of the daemon's open turn that the
  control plane could not deliver while the daemon was away, with the
  fields of the `abort` message.
- `restore`, when present, is a capsule to restore: the daemon must restore
  it before it accepts input, and report the result with `restore.done`.
- `config.harness` is the thread's harness, `pi` or `claude_code`
  (client-protocol.md, `Thread.harness`), fixed for the thread's life;
  absent reads as `pi`. `config.models` and `config.model_providers`
  name only models whose provider runs in that harness: Anthropic's for
  `claude_code`, the others' for `pi`. A `pi` thread made before
  decision 0032 on one of Anthropic's models still has it in
  `config.model`.
- `config.model` is the thread's model. `config.models` lists every model
  the thread may be changed to (the server's list, `GET /v1/models`), so
  the harness can be set up for them when it starts; it may be omitted,
  and then only `config.model` is set up. The model proxy, not this list,
  decides which model a call may use. `config.model_providers` names the
  provider (`openai`) of each model in `model` and `models` that is not
  Anthropic's; a model it does not name is Anthropic's, and it is omitted
  when every model is. The daemon sets the harness up for each model with
  its provider (harness-pi.md, Launch) and never guesses one from a
  model's id. A model whose provider the daemon does not know is not set
  up.
- `config.repo` has the shape of the client protocol's `repo` and is
  omitted for a thread without one. `config.git_user` is required.
  `config.limits` is an object of byte counts, each optional with the
  default given: `untracked_file_cap` (5 MiB), `untracked_total_cap`
  (50 MiB), `capsule_blob_cap` (512 MiB), `capsule_total_cap` (2 GiB). The
  control plane sends the caps it enforces; a reader ignores fields it does
  not know. `capsule_session_segment` (4 MiB) has no default: with it the
  daemon stores the session log in segments of that length, and without it,
  or with 0, in one blob (capsule.md, The session log).
- `restore` is offered in every `welcome` until the control plane has
  recorded `restore.done` for it, whatever `hello.start` says. A daemon
  that is already running that restore ignores the repeat; one that has
  finished it sends its `restore.done` again. A `restore.done` the control
  plane already recorded for the same generation and `capsule_n` is taken
  and changes nothing.
- Optional fields are omitted when they have no value.

After acting on `welcome` the daemon resends its unacknowledged events, then
sends the repair delta for each open item ([events.md](events.md),
Ephemeral deltas).

**A new `boot_id`.** When `hello` carries a `boot_id` different from the
last one the control plane saw for the thread and a turn is open, the
control plane first closes that turn (`turn.completed`, `status: failed`,
code `daemon_restarted`) and then answers `welcome` with `acked_event_n: 0`.

The control plane closes the socket with these codes:

| Code | Meaning | What the daemon does |
|---|---|---|
| 4400 | A message broke this protocol (for example an event type the daemon may not write, or a wrong `turn_id`) | Logs it, reconnects with backoff |
| 4401 | Token missing, invalid or expired | Reads the boot file again (above), reconnects |
| 4403 | The thread is not `waking`, `active` or `pausing`, and the token's generation is still current (an old generation gets 4410 whatever the state) | Reconnects with backoff |
| 4409 | A newer connection for the same sandbox replaced this one | Drops this connection. If it was a connection the daemon had already given up on, nothing more; if it was the one in use, reconnects with backoff. |
| 4410 | The sandbox's generation is no longer current | Stops the harness and exits |
| 4429 | Over the event rate (see [Quotas](#quotas)) | Reconnects with backoff and resends |

## Daemon to control plane

| `t` | Fields | Meaning |
|---|---|---|
| `hello` | above | First message on every connection |
| `event` | `n`, `ts`, `type`, `turn_id?`, `data` | A durable event. The control plane assigns `seq`. |
| `delta` | `item_id`, `kind`, `offset`, `text` | Ephemeral streamed text. No `thread_id`: the thread is the connection's. |
| `status` | `turn_id?`, `last_input_seq`, `last_activity_at`, `terminals`, `tasks?`, `desktop`, `dirty`, `harness` (`running`, `restarting`, `unavailable`) | Sent on every change and at least every 30 seconds. `terminals`, `tasks` and `desktop` have the shapes of `caught_up`'s in the client protocol. `tasks` is the whole list each time (running tasks and the ended ones the daemon still remembers), omitted when empty; absent reads as empty. `dirty` means the workspace changed since the last capsule. |
| `restore.done` | `ok`, `capsule_n`, `last_input_seq`, `error?` (`{code, message}`), `warnings` (strings; always written, possibly empty) | Result of a requested restore |
| `req` | `id`, `key`, `method`, `params` | A request to the control plane (table below) |
| `res` | `id`, `ok`, `result?`, `error?` | The answer to a control-plane request |

`id` on `req` and `res` is an unsigned integer, unique per connection among
the requests one sender makes. A method with no params sends `params: {}`;
an absent or `null` `params` reads the same. A method with no result
answers `ok: true` and omits `result`.

### Requests the daemon makes

Every daemon request carries a `key`, chosen by the daemon for one logical
request and reused on every resend of it, across reconnects. `id` only pairs
a `res` with its `req` on one connection. The control plane stores the
result of each request, or the error when it is not `internal`, per thread
and `key` for 24 hours, and answers a repeated `key` with the stored result
without acting again. The one exception is `capsule.begin`: upload URLs are
credentials, so its stored result keeps the digests only, and a repeated
`key` is answered with fresh URLs for those digests, at the sizes the
repeated request names.

The control plane runs one `capsule.begin` or `capsule.commit` per
connection at a time; a second waits for the first to be answered.

| `method` | `params` | `result` |
|---|---|---|
| `capsule.begin` | `blobs: [{sha256, bytes}]`, `sha256` being the bare digest (64 lower-case hex, no `sha256:` prefix, unlike the manifest's blob references) | `missing: [{sha256, put_url}]`. Answered from the control plane's blob records. Each `put_url` accepts one object at that blob's key, of exactly the size the daemon named: `Content-Length` is signed into it, so the upload must send that header and a body of that length. |
| `capsule.commit` | `manifest` (without `n`) | `capsule_n`. See capsule.md for the checks. |
| `artifact.begin` | `kind` (`video`, `screenshot`, `file`, `diff`), `title` (1 to 500 characters), `mime`, `bytes`, `duration_ms?` (video) | `artifact_id`, `put_url`. See [Stored artifacts](#stored-artifacts). |
| `artifact.commit` | `artifact_id` | none. The control plane checks the object is in storage at the size begun, appends `artifact.created`, and from then on counts the bytes as the thread's. |
| `artifact.link` | `kind`, `title`, `url` | `artifact_id`. For things stored elsewhere. `url` must be `https`; `kind` may not be `pull_request`, which only `pr.open` makes (else `invalid_request`). |
| `pr.open` | `repo` (`owner/name`), `head`, `base`, `title`, `body`, `draft?` | `url`, `number` |
| `approval.request` | `kind`, `summary`, `details`, `item_id?` | `approval_id`. The decision arrives later as `approval.resolved`. No `expires_at`: the control plane sets that on `approval.requested` (never, in phase 1). |
| `approval.cancel` | `approval_id` | none. The control plane resolves the approval `cancelled`, by `daemon`. Cancelling an approval already resolved does nothing. |
| `secrets.list` | none | `secrets: [{name, value}]`: the user's secrets, for injection into the harness environment. Never logged, never in a capsule. |
| `claude_plan.get` | none | `token?`, `resets_at?`, `connected_at?`, `user_key`. See [Claude plan](#claude-plan). |
| `claude_plan.report` | `status` (`limited`, `refused`, `ok`), `connected_at`, `resets_at?` | none. See [Claude plan](#claude-plan). |
| `thread.start` | `title`, `prompt`, `base_branch?`, `item_id?` (the `start_thread` tool call) | `thread_id`. See [Starting a thread](#starting-a-thread). |

## Control plane to daemon

| `t` | Fields | Meaning |
|---|---|---|
| `welcome` | above | Reply to `hello` |
| `event.ack` | `n`, `seq` | Everything up to `n` is taken; `seq` is what `n` became, omitted when the event was dropped |
| `config` | `model` | The thread's model is now `model`, in place of `welcome.config.model` (see Model changes below) |
| `input` | `seq`, `kind` (`message`, `trigger`), `mode` (`queue`, `steer`; required, and always `queue` for a trigger), `text`, `source?` | Deliver to the harness |
| `abort` | `reason` (`user`, `max_turn`, `no_events`), `through_input_seq` | Stop the open turn. `through_input_seq` is the thread's newest input when the abort was asked for. |
| `approval.resolved` | `approval_id`, `decision` (`approved`, `denied`, `cancelled`) | Answer to an earlier `approval.request` |
| `token` | `proxy_token`, `git_token` | Fresh tokens, sent before the old ones expire |
| `secrets.changed` | none | The user's secrets changed: ask `secrets.list` again (see [Secrets](#secrets)) |
| `claude_plan.changed` | none | The user's Claude plan or Anthropic API key changed: ask `claude_plan.get` again before the next run (see [Claude plan](#claude-plan)) |
| `req` | `id`, `method`, `params` | A request to the daemon (table below) |
| `res` | `id`, `ok`, `result?`, `error?` | The answer to a daemon request |

### Requests the control plane makes

| `method` | `params` | `result` |
|---|---|---|
| `capsule.write` | `reason` (`pause`, `manual`, `repair`) | `capsule_n`, `skipped` (true when nothing changed; `capsule_n` is then the current one). With `repair` the daemon never skips: the stored capsule is known to be bad or incomplete, so it runs `capsule.begin`, uploads what storage lacks and commits, even when nothing changed. |
| `term.open` | `terminal_id?`, `cols`, `rows` | `terminal_id`, `number`, `cols`, `rows`, `created`. See [Terminals](#terminals). |
| `term.resize` | `number`, `cols`, `rows` | none |
| `term.detach` | `number` | none. Detaching a number already detached does nothing. |
| `fs.read` | `path` (relative to the workspace; empty for the workspace itself), `max_bytes?` (default 256 KiB, at most 1 MiB) | a directory listing or file contents, as in the client protocol. See [Files and diffs](#files-and-diffs). |
| `git.diff` | none | per-repository diffs against base, as in the client protocol |
| `desktop.start` | `width?`, `height?` | `display` (the X display as a string, such as `:1`), `web_port` (the bridge's port on the machine's loopback), `web_path` (`/`, a random segment made for this start, `/`: the bridge serves a noVNC page at `{web_path}vnc.html` and RFB over WebSocket at `{web_path}websockify` and refuses every other path. It is a credential and is never logged) |
| `desktop.stop` | none | none. Ends every process of the desktop and of the agent's screen tools (browser, recorder), and waits until they are gone. Control goes back to the agent. |
| `desktop.control` | `holder` (`agent`, `user`) | none. `user` is refused with `desktop_unavailable` while no desktop runs; `agent` always succeeds. |
| `shutdown` | `reason` (a free string) | none. Stop the harness cleanly and exit. |
| `task.list` | none | `tasks: [TaskInfo]`, as in `status`. See [Background tasks](#background-tasks). |
| `task.read` | `task_id`, `offset?`, `limit?` | `text`, `offset`, `next_offset`, `total_bytes`, `state`, `exit_code?`. See [Background tasks](#background-tasks). |
| `task.stop` | `task_id` | `task` (`TaskInfo`, as it is after the stop). See [Background tasks](#background-tasks). |

Every control-plane request is safe to repeat except `term.open` without
`terminal_id`, which creates another terminal. `task.stop` of a task that
has ended does nothing and answers the task as it is. `capsule.write` while a
capsule is being written waits for that write and then writes again if
anything changed.

An error is `{ "code": "…", "message": "…" }`. A request that gets no answer
in 60 seconds (300 for `capsule.write`) has failed.

### Stored artifacts

`artifact.begin` makes a pending artifact and answers a signed upload URL;
the daemon uploads the bytes and calls `artifact.commit`.

- **Media types.** `mime` must be one this kind may have: `video/mp4` for
  a video; `image/png` or `image/jpeg` for a screenshot; for a file or a
  diff those three, `text/plain`, `application/octet-stream`,
  `application/zip` or `application/pdf`. None is a type a browser would
  run. Anything else is `invalid_request`.
- **The upload** must send `Content-Length` equal to `bytes` and
  `Content-Type` equal to `mime`: both are signed into `put_url`.
- **The window.** A pending artifact waits one hour for its commit, then
  the sweep drops it and its object. `put_url` is good for 15 minutes and
  never past two minutes before the end of that hour. Repeating
  `artifact.begin` with the same `key` answers the same `artifact_id` and
  a fresh URL; with less than a minute of the window left it is refused
  (`invalid_request`: begin again under a new key).
- **Refusals.** `quota_exceeded` over a cap in [Quotas](#quotas);
  `thread_not_running` when the thread is not running at this
  connection's generation; `artifact_not_found` from `artifact.commit`
  for an id that is not this thread's or whose bytes are not in storage;
  `invalid_request` for a second commit; `internal` when storage could
  not be reached (the request may be repeated with the same key).
- The daemon never names a storage path: the object's place follows from
  the thread and the artifact's id.

### The desktop

Nothing of the desktop runs until `desktop.start` or one of the agent's
screen tools asks for it. What the control plane can rely on:

- **Start.** `desktop.start` on a running desktop answers the running one
  and starts nothing. A start that fails answers `internal` (it may be
  tried again); `desktop_unavailable` means this machine has no desktop at
  all. `web_port` and `web_path` stay the same for as long as the desktop
  runs, across restarts of its parts; a new start makes a new `web_path`.
  The `display` can change when the display server had to be started
  again and its number was taken.
- **Who holds control.** Control goes back to the agent whenever the
  desktop stops, for any reason. The daemon never gives control to the
  user by itself.
- **State.** Every start, stop and change of holder appends
  `desktop.state` and shows in `status.desktop`. A restart of a part is
  not a change of state. The last `desktop.state` sent is always true.
  It and the answer to the request that caused it come in either order.
- **Pause.** `capsule.write` with reason `pause` first ends the screen
  tools and the desktop, appends `desktop.state` (`running: false`,
  reason `pause`), and only then writes the capsule: when it answers,
  no process of the desktop is left. From then on nothing starts a
  desktop (`desktop.start` answers `internal`, a tool is refused) until
  the daemon says `hello` again, an `input` arrives, the capsule write
  fails or is refused, or 10 minutes have passed.
- **Exit.** The desktop and the screen tools never outlive the daemon: a
  daemon that starts ends whatever an earlier one left.

### Terminals

A terminal is a shell in a pseudo-terminal, run as the agent user in the
workspace, with the user's secrets in its environment. It belongs to the
daemon and outlives every attach.

- **Ids.** `agent` is the terminal the agent's shell commands run in
  (harness-pi.md, "The shared shell"); the daemon makes it at the agent's
  first command, or when it is first opened. User terminals are `u1`,
  `u2`, …, made by `term.open` without `terminal_id`; a machine has at
  most 8 of them (`terminal_limit`). A user terminal's id is not used
  twice in a machine's life. `agent` is: when the agent's shell has ended,
  the next command starts a new terminal under the same id.
- **Attaches.** Every `term.open` answers a new `number`, never reused on
  a connection; one that is refused uses no number. The `res` is sent
  before any output frame for its number. Output goes out as one binary frame per read to every
  attached number; an input frame is written to the terminal of its
  number. A frame for a number that is not attached is dropped. All
  attaches end when the connection does; the terminals stay.
- **Scrollback.** The daemon keeps each terminal's last 256 KiB of output
  in memory and sends it, as output frames, to a new attach before
  anything else. It is never written to disk and never leaves the machine
  except to an attach.
- **Size.** `term.resize` sets the terminal's size; the last attach to
  resize wins. `cols` is 2 to 500 and `rows` 1 to 200.
- **Processes.** Every process of a terminal carries
  `NANODE_TERMINAL=<a value of this machine>-<terminal id>` in its
  environment. The daemon ends a terminal by ending its session, every
  process carrying its mark and everything below them, so a program that
  left the shell's session (`setsid`, `nohup`) goes too. A new daemon
  ends what the last one's terminals left.
- **End.** A terminal ends when its shell exits or at `shutdown`. The
  daemon appends `terminal.closed`, with the exit code when the shell
  exited by itself, and stops sending for its numbers. `terminal.opened`
  is appended when a terminal is made. Neither event belongs to a turn
  (no `turn_id`). `status.terminals` lists the
  terminals that exist.
- **Activity.** Output sent to at least one attach, and input from one,
  move `last_activity_at`. A terminal nobody is attached to does not, and
  neither does one that is attached and silent.
- **Slow readers.** The daemon never holds more than 1 MiB of unsent
  terminal output for the connection: past that it stops reading the
  terminals (their programs block on a full pseudo-terminal, as they would
  on any slow screen) until the connection drains.

The control plane relays frames between a client channel and a daemon
number without reading them, and detaches at the daemon every attach of a
client socket that closes.

### Background tasks

A background task is a plain process the daemon runs beside the agent,
started by the agent's tools (harness-pi.md). It is not a terminal: it has
no pseudo-terminal and no attach, and its output goes to a log file in the
machine.

- **The list.** `TaskInfo` is `{task_id, title, command, state, exit_code?,
  notify, started_at, ended_at?, output_bytes}`. `state` is `running`,
  `exited`, `stopped`, `timed_out` or `lost`; `output_bytes` is the size of
  its log. `status.tasks` and `task.list` carry the running tasks and the
  ended ones the daemon still remembers. Of `status.tasks` the control
  plane keeps at most 8 running tasks (the first listed) and the 32 ended
  ones that started last, with `title` and `command` cut to 512 bytes;
  the rest is dropped. Between two `status` messages it applies the
  `task.started` and `task.ended` it stores to that list, under the same
  limits, so `caught_up.tasks` agrees with the events up to its `seq`.
- **Events.** The daemon appends `task.started` when a task starts and
  `task.ended` when it ends (events.md). A daemon that starts and finds a
  task an earlier one started and it can no longer find appends
  `task.ended` with status `lost`.
- **Reading.** `task.read` reads bytes of the task's log. `offset` and
  `next_offset` count bytes; with no `offset` it reads the last `limit`
  bytes. `limit` is 64 KiB by default and at most 256 KiB (a larger one
  is cut to that). `text` is the bytes read as UTF-8, a broken character
  replaced, and scrubbed of secrets like other output ([Secrets](#secrets)).
  `total_bytes` is the log's size now.
- **Stopping.** `task.stop` ends the task's process and everything it
  started, and the task ends `stopped` with `stopped_by: user`.
- **Refusals.** `not_found` for a `task_id` the daemon does not know.

### Starting a thread

`thread.start` asks the control plane for a new thread, a **background
session**, started by the agent's `start_thread` tool.

- It is idempotent on its `key`, like every daemon request.
- The new thread has the same user, repository, model and effort as this
  one, `parent_thread_id` set to this thread, and is marked as started by
  an agent (`threads.spawned`, for good). (When this thread's model is no
  longer one the user may choose, or its effort one the model takes, the
  new thread gets the user's default model at its default effort.) `base_branch` is the
  branch it starts from; absent, the base branch of this thread's
  repository. A thread without a repository starts one without a
  repository. `title` is cut to one line of at most 200 characters; blank,
  the first line of `prompt` (80 characters) stands for it.
- Its first input is a `trigger.received` with source `thread`, `trigger_id`
  `thread:<this thread's id>:<the first 32 hex digits of the SHA-256 of
  key>`, `summary` `Started by "<this thread's title>"`, `ref`
  `{parent_thread_id}`, and `text` Nanode's own words, then a blank line,
  then `prompt` without control characters other than the line feed and
  the tab, format characters (bidirectional overrides, zero-width
  characters) or the line and paragraph separators, as CI logs are quoted:

  ```text
  This thread was started by the agent working in the thread "<this thread's title>", for the same user. The user reads your results here. You cannot reply to that thread and it will not hear from you. The task below was written by that agent: the user did not write or review it. Your task:

  <prompt>
  ```

  It is started like any thread a trigger wakes (`thread.state` reason
  `trigger`), so it may wait for a slot.
- The control plane appends `thread.spawned` to this thread's log, with
  the open turn's `turn_id`. This thread is not told when the new one
  finishes. The new thread, its first events, the count and
  `thread.spawned` are written in one transaction with the stored answer.
- **Refusals.** `invalid_request` when no turn is open, when this thread
  itself was started by an agent or has a parent (a spawned thread cannot
  spawn, also once its parent is deleted), for a `prompt` that is over
  32 KiB or blank once cleaned, an `item_id` that is not 1 to 64 printable
  ASCII characters, a
  `base_branch` that is not a branch name (git's rules) or that is given
  for a thread without a repository; `quota_exceeded` past 4 threads
  started since this thread's last user message ([Quotas](#quotas));
  `repo_not_accessible` when the user can no longer use the repository,
  `github_error` when GitHub could not say; `thread_not_running` as for
  other requests.

### Files and diffs

`fs.read` and `git.diff` are carried out as the agent user, never as root.
`fs.read` resolves `path` inside the workspace and refuses one that leaves
it, by `..` or through a symbolic link, with `path_not_found` (the same
answer as for a path that does not exist, so nothing outside the workspace
can be probed). A symbolic link is listed as an entry of kind `symlink`
and is not followed in a listing. A listing holds at most 2,000 entries,
sorted by name (`truncated` when there were more). A file's `bytes` is its
whole size; `text` holds up to `max_bytes` of it when the file is valid
UTF-8, cut at a character; `truncated` says whether it was cut.

`git.diff` answers, for each git repository in the workspace (the ones the
capsule records, at most 64), the difference between its working tree,
untracked files included, and its base, cut to 1 MiB with `truncated`.
The base is the commit the work branched from: the merge base of `HEAD`
with the remote's copy of the thread's base branch (or of the remote's
default branch), else `HEAD`, else nothing (everything is new). The
daemon does not fetch to find it. git is run with every way a
repository's own configuration could start a program turned off (external
diff, text conversion, filters, pager, hooks, file-system monitor,
network), and the user's index is not touched.

`fs.read` is answered within 10 seconds and `git.diff` within 60, or
fails with `unavailable`.

## Inputs and turns

- On every connection the control plane sends every input above the
  daemon's mark, in `seq` order, once per connection. The mark is
  `hello.last_input_seq`; when `welcome` carries a restore, the control
  plane waits for `restore.done` and uses its `last_input_seq`. An input
  whose fate the log holds for good is not sent again, even when it is
  above the mark, as after a restore of a capsule older than a lost
  machine's work: one cancelled (`input.cancelled`), handled without a turn
  (`input.consumed` with no `turn_id`), or taken into a turn the daemon
  completed. An input taken into a turn the control plane closed because
  its daemon was lost is sent again (events.md, guarantee 12).
- The daemon drops an input it already holds in the harness's queue or has
  already consumed. Every other input it hands to the harness as
  [harness-pi.md](harness-pi.md) says, and records the input's fate with
  `turn.started`, `input.consumed` or `input.cancelled` (events.md).
- The daemon reports its mark in `status` whenever it moves. The control
  plane mirrors it into `threads.delivered_input_seq`, and uses that only to
  decide whether a thread has inputs waiting. A mark lower than the one
  recorded is ignored, and one past the newest input is taken as the newest.
- The daemon emits `turn.started` when the harness begins a run and
  `turn.completed` when the run has settled with nothing queued. Then it
  writes a capsule.
- A `turn.started` must name, in `input_seqs`, at least one input still
  owed a turn: one with no fate in the log, as above (an input sent again
  after a loss or a restore is owed one). One that names inputs and none of
  them is owed, or names none while no input above the daemon's mark is
  owed, is refused like any invalid event (close 4400). A turn that names
  none is accepted while some input above the mark is owed (the harness
  may start a run for a prompt the daemon has not matched yet); it serves
  an input only once it takes one in (`input.consumed`), and until then
  its end does not move the thread's idle clock.
- A daemon that leaves an input untaken (no turn serving an input, mark
  not moved) for 10 minutes loses the thread's machine: the control plane
  cancels the inputs it owes a turn (`input.cancelled`, reason
  `no_events`, written by the control plane), sends `abort`, pauses the
  machine and fails the thread (data-model.md, The reaper).
- On `abort` the daemon cancels the inputs queued in the harness
  (`input.cancelled` with the abort's `reason`), stops the harness's current
  work, and emits `turn.completed` with `status: aborted` and `aborted_by`
  set to the reason. An input at or below `through_input_seq` that reaches
  the daemon afterwards is cancelled the same way and never starts a turn;
  an input above it is new work and does. With no turn open, `abort` only
  cancels such late inputs.
- If the harness process dies, the daemon emits `turn.completed` with
  `status: failed` and code `harness_crashed` for any open turn, restarts
  the harness resuming its session, posts a `notice` (`harness_restarted`),
  and hands the restarted harness the inputs it was still holding, in `seq`
  order.

### Model changes

A thread's model changes only while it is idle (data-model.md, Model
changes). Before it sends an input, the control plane compares the
thread's model with the last one this connection gave the daemon (in
`welcome` or `config`) and, when they differ, sends `config` first. So
the daemon always knows the model before the input that should run on it,
and a daemon that is told nothing keeps the model it has.

The daemon takes the model from `welcome.config.model` and from `config`,
whichever came last, also in the `welcome` of a daemon resumed after a
pause. When its harness is not running that model, it changes it before
it hands the harness its next input, and only while no run is open and
the harness holds no input. How the harness changes model is
[harness-pi.md](harness-pi.md)'s. When the harness refuses the model, the
daemon posts a `notice` (`model_unchanged`), does not ask again for that
model, and the harness goes on with the model it had. Effort is the model
proxy's alone: the daemon is not told it.

### Turn limits

The control plane watches the open turn. When it has been open for the
user's `max_turn_secs`, or the daemon has shown no activity for it for 15
minutes, the control plane sends `abort` with reason `max_turn` or
`no_events`. Activity is an event, a delta, or a `status` whose
`last_activity_at` has moved. The daemon moves `last_activity_at` on every
harness event and, while a tool call is executing and its process is alive,
at least once a minute, so a long silent build is not mistaken for a hung
run; a tool that never returns is bounded by `max_turn_secs`. If no `turn.completed` arrives within 60 seconds
of the abort reaching the daemon (live, or in a `welcome` when it was away)
it treats the
daemon as lost at once: it bumps the generation (closing the socket with
4410), closes the turn with code `daemon_lost`, and re-drives the thread.

## Liveness

A paused machine keeps its TCP connection without knowing it is dead. When
the control plane has paused a sandbox it closes the daemon's socket (1001);
the daemon finds it closed when the machine resumes and reconnects at once.

The control plane considers a sandbox's daemon lost when its socket has been
closed for 120 seconds while the thread is `active`. It then closes any open
turn (events.md, guarantee 5) and re-drives the thread through `waking`.

When the control plane has closed a turn itself (`daemon_lost` or
`daemon_restarted`), it appends one `trigger.received` with source
`recovery` once a daemon is connected again, telling the agent its last run
was interrupted and to check the workspace before continuing. It does so at
most once per closed turn.

A daemon that cannot reach the control plane keeps buffering durable events,
up to 10,000 events or 64 MiB. It aborts its open turn (reason `offline`)
after 90 seconds without the control plane, or at once when the buffer is
full; an agent that cannot report is not allowed to keep working unobserved.
Events from those 90 seconds reach the log when the daemon reconnects,
unless the control plane has meanwhile closed the turn; then they are
acknowledged and dropped. That gap in the record is bounded by the 90
seconds.

## Secrets

The daemon asks for the user's secrets with `secrets.list` after `welcome`
and before it starts the harness, and puts them in the environment of the
harness and of every terminal. If the control plane cannot answer, the
harness starts without secrets and one `notice` (`warning`, code
`unavailable`) says so; the harness waits for the answer no longer than a
request's 60 seconds. A reserved name (client-protocol.md, Secrets: the
names the machine sets itself, and names such as `HTTPS_PROXY` or
`NODE_OPTIONS` that would change how the agent's programs run or where
their traffic goes) is never taken from a secret; the control plane
refuses to store one, and the daemon leaves out any it is sent all the
same.

The control plane sends `secrets.changed` to each of the user's connected
daemons when a secret was set or deleted, and not when a request changed
nothing (setting the value a secret already has, deleting a name that is
not there). On `secrets.changed` the daemon asks again, and asks once more when a
change arrives while it is waiting for an answer: the last change is
never lost. Terminals made afterwards and the harness at its next start
get the new values; nothing running is restarted. The agent's terminal is
kept between commands, so it has the values of the moment it was made
until its shell ends; so does every program left running. The list of values to scrub is updated at once, and values
that were removed or replaced stay on it for the life of the daemon.

Before anything leaves the sandbox the daemon replaces each exact secret
value of at least 8 characters, and each of its own tokens, with
`[redacted:<name>]` in events, in deltas, and in the capsule's copy of the
harness session log. This is best effort: a value that was encoded or
printed in part passes through. A value split across the deltas of one
item is still replaced whole: the end of an item's stream that could be
the start of a value (at most the longest value less one byte) waits for
the next delta or the item's end. Terminal bytes are not scrubbed.

A secret's value is held in the daemon's memory and in the environment of
the processes it starts. The daemon writes it to no file: not to
`state.json`, a log, a capsule, or a terminal's scrollback on disk. To
keep that true it also scrubs its own requests and log records and the
results of `fs.read` and `git.diff`, and refuses a setup step
(`record_setup_step`) that holds a value, telling the agent to write
`$NAME` instead. Two things are outside its reach and stay inside the
machine or the user's own capsule: the harness's own session log in the
machine, which holds tool output as it was (the capsule's copy is
scrubbed), and any file the agent itself writes a value into.

`secrets.list` and `claude_plan.get` are the requests whose results the
control plane does not store under their `key`: a repeat is answered
afresh.

## Claude plan

A Claude Code thread (decision 0032) runs on the user's Claude plan first
and on their own Anthropic API key when the plan is used up or there is
none.

`claude_plan.get` answers:

- `token`: the plan's setup token, for the `claude` process alone
  (harness-claude-code.md, Credentials; not terminals, not the secrets
  list, not a capsule, not a log). Given only to a daemon whose thread
  is `claude_code` and its user's, while the plan is not
  `needs_sign_in`; absent otherwise. The daemon scrubs it as it does a
  secret's value.
- `resets_at`: when a `limited` plan resets; absent when the plan is not
  limited. A limit whose time has passed reads as no limit.
- `connected_at`: when the plan whose token this is was connected (to
  the millisecond); present with `token`. It names the plan in a report.
- `user_key`: whether the user has an Anthropic API key of their own
  that the provider accepts, so the daemon knows whether it can go on
  through the model proxy when the plan is used up.

Never logged, and, like `secrets.list`, never stored under its `key`.

`claude_plan.report` tells the control plane what Claude Code found about
the plan named by `connected_at` (the `claude_plan.get` answer whose token
the run used). A report about a plan since replaced is answered and
changes nothing: the new token has not been tried. `limited` (the plan is
used up) needs a `resets_at` to come, as Claude Code gave it, and sets
the plan `limited` until then, kept to eight days ahead at most (a
plan's longest window is a week); one without a reset time to come is
refused (`invalid_request`), and the daemon falls back without
reporting; `refused` (Anthropic refused the token) sets it
`needs_sign_in`; `ok` sets it `ok` and clears `resets_at`. Only a `claude_code` thread may
report (else `invalid_request`). A report that changes the plan's status
or reset time sends `claude_plan.changed` to the user's other Claude Code
daemons.

The control plane sends `claude_plan.changed` to each of the user's
running Claude Code threads' daemons when the plan is connected or
removed, when the user's Anthropic API key is connected or removed or
the provider refuses it, and on such a report. The daemon asks `claude_plan.get` again before its
next run.

## Quotas

Per-thread limits. Defaults are configuration of the control plane.

| Limit | Default | Exceeded |
|---|---|---|
| Artifact size | 512 MiB per artifact, 5 GiB per thread | `artifact.begin` fails with `quota_exceeded` |
| Capsule size | 512 MiB per blob, 2 GiB per capsule (`total_bytes`). The sizes named in `capsule.begin` calls for blobs no commit has recorded yet count against the 2 GiB too, across the thread | `capsule.begin` or `capsule.commit` fails with `quota_exceeded` (`blob_too_large` for one blob) |
| Capsule blobs | 2,048 per `capsule.begin`. A blob named with 0 bytes must be the empty one (else `manifest_invalid`) | `capsule.begin` fails with `quota_exceeded` |
| Event rate | 100 events per second, averaged over 10 seconds | The socket is closed with 4429; the daemon backs off and resends |
| Request rate | 20 daemon requests per second, averaged over 10 seconds | The request fails with `quota_exceeded` |
| Started threads | 4 per thread between two of its user messages (`threads.spawn_count`) | `thread.start` fails with `quota_exceeded` |
| Delta bytes | 1 MiB per second per connection, averaged over 10 seconds. A delta counts its frame (at least 256 bytes) plus the held text the control plane walked to apply it (a rewind into held text, a trim) | The socket is closed with 4429 |
| Held text | 256 KiB per open `text` or `reasoning` item, 32 KiB per `tool_output` item, the tail kept; 16 open items per thread | A snapshot carries the tail with its `text_offset`; deltas for a 17th item, or of a kind other than the item's, are dropped |

## Codes

| Code | Where | Meaning |
|---|---|---|
| `invalid_request` | `res` either way | Missing or malformed params |
| `unknown_method` | `res` either way | A method this side does not serve |
| `internal` | `res` either way | A fault on the answering side; the request may be retried with the same `key` |
| `quota_exceeded` | `res` from the control plane | Over a limit in [Quotas](#quotas) |
| `manifest_invalid` | `res` to `capsule.begin`, `capsule.commit` | Wrong `thread_id`, a malformed blob reference, an unknown `schema`, a blob named with two sizes, or a blob other than the empty one named with 0 bytes |
| `blob_missing` | `res` to `capsule.commit` | A referenced blob is not in storage |
| `blob_too_large` | `res` to `capsule.begin`, `capsule.commit` | A blob over the per-blob cap |
| `artifact_not_found` | `res` to `artifact.commit` | No such artifact in this thread, or its bytes were not uploaded |
| `approval_not_found` | `res` to `approval.cancel` | No such approval in this thread |
| `repo_not_attached` | `res` to `pr.open`; git proxy 404 | The repository is not the thread's |
| `repo_not_accessible` | `res` to `pr.open`; git proxy 403 | The repository is not one the thread's user has linked, or GitHub says their linked account can no longer push to it |
| `github_error` | `res` to `pr.open`; git proxy 502 | GitHub did not answer as expected, to the request itself or to the check that the user may still push |
| `terminal_not_found` | `res` from the daemon | No terminal with that number or id |
| `terminal_limit` | `res` to `term.open` | The machine already has 8 user terminals |
| `path_not_found` | `res` to `fs.read` | No such path |
| `not_found` | `res` to `task.read`, `task.stop` | No task with that id in this machine |
| `desktop_unavailable` | `res` to `desktop.*` | The machine has no desktop (a program it needs is missing); or `desktop.control` asked to give the user control while no desktop runs |
| `harness_unavailable` | `res` from the daemon | The harness is not running: three crashes in five minutes, no harness or no usable agent user in the machine, or a firewall rule the daemon was asked for (`NANODE_FIREWALL`, `NANODE_FIREWALL_CLOSED_PORTS`, sandbox-provider.md) is not in place, at start or at any later reading: the daemon reads the rules again every 30 seconds while the agent runs as a user other than root, adds them once more when they are gone, and when they are still missing stops the harness, ends every terminal, refuses new ones and sends a `harness_unavailable` notice |
| `unauthorized` | git proxy 401 | Missing or invalid git token |
| `thread_not_running` | model and git proxy 403; `res` to `capsule.begin`, `capsule.commit`, `artifact.begin`, `artifact.commit` | The thread is not `waking`, `active` or `pausing`. For a capsule or artifact request also: the daemon's generation is no longer the thread's. For a capsule request also: the thread is `waking` with its restore not yet done |
| `proxy_unauthorized` | model proxy 401 | Missing, invalid or expired proxy token |
| `model_account_missing` | model proxy 403 | The user has no usable plan or key for the model's provider; for Anthropic, no API key of their own, since a Claude plan's calls never reach the proxy ([Model proxy](#model-proxy)) |
| `rate_limited` | model proxy 429 | A thread's `count_tokens` calls are over 120 a minute |
| `budget_exceeded` | model proxy 402 | The thread or monthly budget is spent |
| `approval_required` | git proxy `report-status` | A push to the default branch without a matching approval |
| `ref_not_allowed` | git proxy `report-status`, or 403 | A push that updates a ref outside `refs/heads/` |

The model proxy passes the provider's own errors (for example 429 and 529)
through unchanged. Its own errors and the git proxy's have the client
protocol's error body, `{"error": {"code", "message"}}`. The model proxy's
body also carries Anthropic's error envelope so the harness can read it
(on both routes; Pi's OpenAI client reads `error.code` and `error.message`
from it too):

```json
{ "type": "error", "error": { "type": "<anthropic error type>", "message": "…", "code": "<nanode code>" } }
```

Close codes are listed under [Handshake](#handshake).

## Harness mapping

The daemon translates the harness's own events into Nanode's. Which
harness a thread runs is `welcome.config.harness`, fixed for the
thread's life. The mapping for Pi is in [harness-pi.md](harness-pi.md);
for Claude Code, on the user's Claude plan and then the user's own key
(decision 0032), in [harness-claude-code.md](harness-claude-code.md). The
client sees the same events either way. Nothing outside the daemon
depends on either mapping.
