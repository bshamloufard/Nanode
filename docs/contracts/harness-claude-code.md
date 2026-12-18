# Harness mapping: Claude Code

How the daemon drives Claude Code and turns what it says into Nanode
events, for threads whose `welcome.config.harness` is `claude_code`
(decision [0032](../decisions/0032-claude-plan-through-claude-code.md)).
This is the only place Claude Code's protocol is known; nothing outside
the daemon depends on it. Threads on other providers' models, and
threads made before decision 0032, run Pi
([harness-pi.md](harness-pi.md)), and everything this page does not
mention is as there: inputs and their outcomes, turns, items, approvals,
background tasks, the shared shell's rules, liveness, the outbox.

Pinned: `@anthropic-ai/claude-code-linux-x64@2.1.346`, Claude Code's
native Linux build (no Node at run time), installed in the image at
`/opt/nanode/claude/claude` from a committed lockfile with
`--ignore-scripts` (`images/sandbox/claude-code/`). The binary is the
published one, unmodified; it never updates itself (`DISABLE_UPDATES=1`,
and the agent cannot write there). The daemon's `--claude-bin` /
`NANODE_CLAUDE_BIN` points elsewhere for tests.

Facts below marked *seen* were checked against the real 2.1.346 binary,
run against a fake Messages API; the rest come from the Agent SDK's types
(`@anthropic-ai/claude-agent-sdk@0.3.346`, which drives the same binary
over the same protocol) and Claude Code's documentation. See Not yet
verified, at the end.

## How the daemon is shaped

The core has one harness engine: inputs, turns, the `waiting` map, items,
approvals, background tasks, liveness and restarts, in the vocabulary of
Pi's RPC. `harness::Running` is the process it drives; for Claude Code it
holds a `claude::Translator`, which turns the engine's commands
(`get_state`, `prompt`, `clear_queue`, `abort`) into Claude Code's
stream-json input and control requests, and Claude Code's output into the
engine's records (`agent_start`, `message_*`, `tool_execution_*`,
`response`, `auto_retry_start`, `compaction_end`). What only Claude Code
says (a permission request, the plan's limit, a refused token, the end of
what it was given) comes to `core/claude_code.rs`, which also owns the
credential (`claude::Plan`) and when a process is started again. Pi's
path through the engine is unchanged.

## Launch

```
<agent home>/.claude/               CLAUDE_CONFIG_DIR: the session transcripts in projects/<cwd>/<id>.jsonl (its settings.json is not read)
descriptor 3                        the plan's token (plan only; Credentials, below)
descriptor 4                        the MCP configuration (Nanode's tools, below)
```

```
cd $NANODE_WORKSPACE/<repo or .>
claude -p --output-format stream-json --input-format stream-json --verbose \
  --include-partial-messages --replay-user-messages \
  --permission-prompt-tool stdio --strict-mcp-config \
  --setting-sources= --settings '{"disableAllHooks":true,"permissions":{"disableBypassPermissionsMode":"disable"}}' \
  --mcp-config /dev/fd/4 --model <model> --disallowedTools <list> \
  (--session-id <thread_id> | --resume <transcript> --allow-account-switch)
```

- One long-lived process; each run is ended by exactly one `result` line.
  It is started as the agent user in its own process group, as Pi is,
  with the terminals' environment and the user's secrets, minus every
  `ANTHROPIC_*` and `CLAUDE_*` variable, then:
  - `CLAUDE_CONFIG_DIR`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`,
    `DISABLE_UPDATES=1`, `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS=1`;
  - `ANTHROPIC_MODEL`, `ANTHROPIC_DEFAULT_OPUS_MODEL`,
    `ANTHROPIC_DEFAULT_SONNET_MODEL`, `ANTHROPIC_DEFAULT_HAIKU_MODEL` and
    `CLAUDE_CODE_SUBAGENT_MODEL`, all the thread's model: the model proxy
    allows only that one, and every alias and subagent uses it;
  - the credential (Credentials, below).
- Descriptors 3 and 4 are pipes the daemon fills and closes before the
  start; `claude` reads them to the end. What they hold is in no
  environment, argument or file. The daemon gives both to the agent
  user (`fchown`): `claude` reads descriptor 3 directly but opens
  `--mcp-config /dev/fd/4` by path, and Linux lets only a pipe's owner
  do that. A pipe left root's, as the root daemon makes it, stops
  `claude` at start (*seen* in a real sandbox, 2026-12-17: `Invalid MCP
  configuration … EACCES: permission denied, open '/dev/fd/4'`, exit 1,
  three times, then `harness_unavailable`).
- Settings: `--setting-sources=` (empty) reads no settings file, neither
  the repository's `.claude/settings*.json` nor
  `CLAUDE_CONFIG_DIR/settings.json`, which the agent can write. Read, they
  could allow tools without `can_use_tool` (`permissions.allow`,
  `defaultMode: bypassPermissions`), add hooks, or send the plan's token
  elsewhere through an `env` block (`ANTHROPIC_BASE_URL`,
  `HTTPS_PROXY`). *Seen* with 2.1.346: with the empty list, settings in
  all three places that allowed `Bash` and the MCP tool, set
  `bypassPermissions` and pointed `ANTHROPIC_BASE_URL` and `HTTPS_PROXY`
  at another server were all ignored: `can_use_tool` was still asked for
  the MCP tool, the other server got no request, and the plan's calls
  went where the daemon said. Without it, the config directory's
  `bypassPermissions` took effect (the run was as root, and `claude`
  refused to start in that mode as root); the repository's `permissions.allow` was ignored
  only because the workspace was not trusted. `--settings` gives the
  daemon's own: no hooks, and no way into `bypassPermissions`. The env
  block is not otherwise needed: the daemon sets every variable it means
  `claude` to have, and nothing the agent writes reaches the process's
  environment. `CLAUDE.md` and auto memory still load (they are prompt,
  not permission).
- `--session-id` is the thread's id, so a new machine finds the session
  by name. A transcript `projects/*/<thread_id>.jsonl` under the config
  directory means the session exists: the process is started with
  `--resume <its path>` and `--allow-account-switch` (it may have been
  started on the other credential). Never `--bare`: it drops the plan's
  sign-in.
- `--disallowedTools` takes away the tools that ask someone at a terminal
  or outlive the run: `AskUserQuestion`, `EnterPlanMode`,
  `ExitPlanMode`, `CronCreate`, `CronDelete`, `CronList`,
  `ScheduleWakeup`, `EnterWorktree`, `ExitWorktree`. On the user's key,
  `WebSearch` too: it is a server-side tool the API bills per search,
  which the proxy's meter cannot see. `WebFetch` stays: it fetches from
  the machine, and its summary is a model call on the thread's model,
  through the proxy. On the plan both are the plan's.
- After the start the daemon sends `initialize` (as Pi's `get_state`); its
  answer marks the harness ready.
- Stopping: an `interrupt` control request, then stdin closed, then
  SIGTERM and SIGKILL after the grace period. Closing stdin or SIGTERM
  alone loses the run's `result` (*seen*).
- The model: a change between runs restarts the process with `--resume`
  on the new model (`set_model` is not used: the five model variables
  would still name the old one). A change asked during a run waits for
  its end, as under Pi. `effort` is not set: the thread has no such
  setting.

## Credentials

The token is in the daemon's memory only, from `claude_plan.get`, asked
before each start of `claude` and again after `claude_plan.changed`. It
is added to the redactor as a secret is (kept for the daemon's life, not
one of its rotating tokens, which drop out after a while: a token the
user replaced may still be valid) and never logged; the daemon logs only
whether there was a token, whether the user has a key, and `resets_at`.

- **Plan.** The daemon starts `claude` with the token in a pipe on
  descriptor 3 and `CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR=3`.
  So the token is in no environment, argument or file: an agent command
  runs as the same user as `claude` and could read
  `/proc/<claude>/environ`, where `CLAUDE_CODE_OAUTH_TOKEN` would be.
  Claude Code read the token from the descriptor, sent it as
  `Authorization: Bearer`, gave its commands neither the variable nor the
  token, and wrote it nowhere under `CLAUDE_CONFIG_DIR` (all *seen*).
  The plan's calls go from `claude` to `api.anthropic.com` (and
  `platform.claude.com` to refresh), not through the proxy.
- **Key.** `ANTHROPIC_BASE_URL=http://127.0.0.1:<forwarder>` and
  `ANTHROPIC_AUTH_TOKEN=nanode-dummy-claude-code-key`. Claude Code sends
  `POST /v1/messages?beta=true` with `Authorization: Bearer <dummy>`
  (*seen*), and `POST /v1/messages/count_tokens`; the forwarder replaces
  the dummy with the proxy token as it does Pi's `x-api-key`, and relays
  to `/v1/proxy/anthropic/v1/messages[/count_tokens]` (daemon-protocol.md,
  Forwarder). The control plane's proxy uses only the user's own key.

Which one a process starts on (`Plan::wanted`): the plan when
`claude_plan.get` gave a token and the plan is not used up: neither the
answer's `resets_at` nor the time this daemon found it used up until
(below) is ahead; else the key when `user_key`; else the plan anyway, so
that Claude Code says when it resets. No token at all: the key, which
the proxy refuses with `model_account_missing` when there is none.

### The plan used up

Claude Code reports it as, in order (*seen*): a `rate_limit_event` with
`rate_limit_info.status: "rejected"`, `resetsAt` (epoch seconds) and
`rateLimitType`; an assistant message with `error: "rate_limit"`,
`api_error: "usage_limit_reached"`, status 429 and text such as "You've
hit your 5-hour limit · resets 4am (UTC)"; a `result` with `is_error`.
Transient 429s are retried by Claude Code itself (`system/api_retry`,
shown as `model_retry` notices) and do not count. Nor does the
`rejected` event alone: with usage credits (`isUsingOverage`) the run
goes on. What counts is the run ending on it: the assistant error
`rate_limit` (`usage_limit_reached`, or its own `rate_limit_info` saying
`rejected`), on a process started on the plan. Its reset is its own
`resetsAt`, else the event's.

1. The plan is taken as used up until that reset, or, when Claude Code
   gave none or one already past, for five hours from now (the plan's
   shortest window). Until then no process starts on the plan, whatever a
   `claude_plan.get` answer says, unless an answer after
   `claude_plan.changed` has no `resets_at` (the plan was found working
   elsewhere) or names another plan (`connected_at`). The daemon reports
   `claude_plan.report {status: "limited", resets_at, connected_at}` once
   for the run with that time, assumed or not, so the control plane
   always gets a reset ahead. Every report carries the `connected_at` of
   the `claude_plan.get` answer whose token the process was started
   with, so that the control plane ignores a late report about a token
   the user has since replaced.
2. The assistant's limit message is not shown as an item; the run's end
   (`result`) is held.
3. If `claude_plan.get` said `user_key: true`: a `notice` `model_retry`
   (warning) says the run goes on on the user's key; open approvals are
   cancelled, subagents ended and open items closed; the process is
   stopped and started again on the key with `--resume` of the same
   session and `--allow-account-switch` (*seen*: the same session id, the
   whole history in the next request). The turn stays open: no
   `turn.completed`, its inputs are not given back. When the new process
   is ready, the daemon writes one user message to it,
   `[Nanode: the user's Claude plan reached its usage limit, so this run
   goes on on the user's own Anthropic API key. Nothing was lost. Carry
   on with the task from where you stopped.]`, and the run goes on. The
   transcript holds everything up to the limit (the request that hit it
   was never answered), so the model sees the user's message and the
   work so far; nothing else is sent again. Inputs that came meanwhile
   wait and run after it, as queued inputs do. A turn switches once: if
   the run on the key ends on the plan's limit again (it cannot, unless
   the process was started on the plan), the turn ends as in 4.
4. If not: the turn ends `failed` with `usage_limit`, whose message names
   the reset Claude Code or the control plane gave
   (`… until 2026-12-12 04:00 UTC …`); an assumed one is not named.

An abort during this ends the turn `aborted`, with no switch: no message
is written to the new process while the run is being aborted, and the
interrupt's answer ends the run.

### Back to the plan

Before each run on an idle process (`Plan::before_run`): after
`claude_plan.changed`, or when the credential the process runs on is no
longer the one wanted (for example the reset has passed), the daemon
asks `claude_plan.get` first and then, if the answer wants another
credential, restarts the process on it with `--resume` before the run.
The first run on the plan that ends without an error after a `limited`
or `refused` report (or after the control plane said the plan resets)
reports `ok`.

### A refused token

An assistant message with `error: "authentication_failed"` on the plan
reports `refused`; the control plane marks the plan `needs_sign_in` and
stops giving the token, and the daemon does not use that token again
(the plan's `connected_at`) until the user connects another. When the run ends,
a user with a key goes on in the same turn on the key, as for the
plan's limit (above), with the notice and the message saying the plan's
sign-in was refused; the turn still switches once. With no key, the
turn ends `failed` with `model_account_missing`.

## Inputs

As under Pi (harness-pi.md, Inputs): one input at a time is written,
and its outcome is recorded from the answer.

- A `message` input on an idle process is a stream-json user message
  (`{"type": "user", "message": {"role": "user", "content": …}, "uuid":
  …, "priority": …}`) and starts a run; `--replay-user-messages` echoes
  it back with `isReplay: true` when Claude Code takes it (*seen*).
- During a run, `steer` writes it with `priority: "next"`: Claude Code
  puts it in the run at the next tool boundary (*seen*). `queue` writes it
  with `priority: "later"`: it runs after the current work, within the
  same Nanode turn. The engine keeps the turn open until every message it
  wrote has been seen and Claude Code is idle (a `result` with nothing of
  ours outstanding).
- The agent's notes file and the background tasks' notices are put
  before the first input of a run as a text block, as under Pi; a notice
  that arrives within a run is written as a message of its own with
  `priority: "next"`.
- Under Pi a turn may wait for its background tasks (Turns: the settle
  hold). Here the same: at the run's end the daemon waits for the tasks
  with `notify`, then writes their results as a new message within the
  same turn. An input that arrives during that wait ends the wait and
  starts its own turn (Pi would join it to the held turn).

## Aborts

`abort` sends `{"type": "control_request", "request": {"subtype":
"interrupt"}}`; the run ends with a `result` whose `terminal_reason` is
`aborted_streaming` (*seen*). `clear_queue` (an abort that also drops
queued inputs) sends `interrupt` with `cancel_queued: true`; the
answer lists the messages that were cancelled, which go back to
`waiting` as under Pi.

An interrupt with nothing running prints no `result` (*seen*: answered
`{"still_queued": []}` and nothing else), and a queued message cancelled
before it started has a `command_lifecycle` `cancelled` and no `result`.
So the daemon also ends an interrupted run when nothing is in work (no
`init`, `command_lifecycle` `started` or replay since the last `result`)
and nothing it wrote is outstanding. When a message is running, its
replay can come after the interrupt's answer and its `result` after
that (*seen*); that `result` ends the run.

While a run is being aborted the daemon writes nothing new to `claude`:
no notice, no background task's result, no message after a credential
switch.

## Output

| Claude Code | Nanode |
|---|---|
| `system/init` | nothing (the session id is the thread's) |
| `stream_event` `message_start` / `content_block_*` / `message_delta` / `message_stop`, main agent | `message_start`, `message_update` text and thinking deltas, `message_end`: an `agent_message` item streamed by offset, a `reasoning` item |
| `assistant` | the message's final blocks; each `tool_use` opens a `tool_call` item (`tool_execution_start`) |
| `user` with `tool_result` | the tool call's end (`tool_execution_end`), its output and `is_error` |
| `user` with `isReplay` | the input was taken |
| `system/api_retry` | `auto_retry_start`: a `model_retry` notice |
| `system/compact_boundary` | `compaction_end` |
| `result` | the run's end; its error, as Pi's (`<status> <message>`), maps to `model_error` and the rest as under Pi |
| `rate_limit_event` `rejected` | its reset is kept; the plan is used up only if the run ends on it (above) |
| `command_lifecycle` | `started`: a message is in work; `cancelled`: it never runs (Aborts) |
| `control_request` `can_use_tool` | Approvals, below |
| anything with `parent_tool_use_id` | a subagent's: its tool calls are the parent `Task`/`Agent` item's children, as Pi's `run_subagent`'s are; its usage counts in the turn's |

Usage: each model call's `message_start` and `message_delta` usage give
`input_tokens`, `output_tokens`, `cache_read_input_tokens` and
`cache_creation_input_tokens`; `stop_reason` `tool_use` and `max_tokens`
are Pi's `toolUse` and `length`. On the plan this is what the plan
spent; the proxy meters only the key's calls.

Tool names: Nanode's own come as `mcp__nanode__<tool>` and are shown
without the prefix, so items, channels and the socket's rules are the
same as under Pi. Claude Code's own: `Bash` (channel `shell`), `Read`,
`Edit`, `Write`, `MultiEdit`, `NotebookEdit`, `Glob`, `Grep` (`files`),
`Task`/`Agent` (`agent`), `WebFetch` (`other`).

## Approvals

Claude Code asks before a tool runs with a `can_use_tool` control
request (`tool_name`, `input`, `tool_use_id`, `agent_id` for a
subagent's). It asked for `Bash` and for MCP tools, and not for a
read-only `Bash` (*seen*). The daemon answers by the same rules as Pi's
`tool_call` hook:

- `Bash` (and `task_start`): the command goes to the same check as
  `bash.check`; a push to the repository's default branch is refused with
  the check's reason (`approval_required: …`), which tells the agent to
  call `request_approval` with `push_default_branch` first. The git proxy
  enforces it either way.
- A subagent's call to a tool that is the main agent's alone
  (`start_thread`, `task_*`, `request_approval`, `open_pull_request`,
  `record_screen`, `record_setup_step`, `browser_*`, `screen_*`) is
  refused: "Not available to a subagent: report back to the main agent."
- Everything else is allowed, with its input unchanged.

The answer is `{"type": "control_response", "response": {"subtype":
"success", "request_id": …, "response": {"behavior": "allow",
"updatedInput": …} | {"behavior": "deny", "message": …}}}`.
`request_approval` itself is one of Nanode's tools (below) and asks the
user through the approval flow, as under Pi.

## Nanode's tools

The daemon serves them as an MCP server over HTTP on `127.0.0.1`, on a
port the OS picks outside the ports closed to the agent user
(`mcp.rs`). `--mcp-config` names it as `{"type": "http", "url":
"http://127.0.0.1:<port>/mcp", "headers": {"Authorization": "Bearer
<token>"}}`. Each `POST /mcp` holds one JSON-RPC message and gets one
JSON answer (202 for a notification); `GET` (a server stream) is 405,
which Claude Code accepts (*seen*). `initialize` (answered with the
protocol version the client asked for), `ping`, `tools/list`,
`tools/call`; anything else is "method not found" (Claude Code first
sends a `server/discover` probe, *seen*). Its tools are Pi's extension's, with
the same descriptions and the same socket methods: `open_pull_request`,
`request_approval`, `record_setup_step`, `task_start`, `task_output`,
`task_stop`, `start_thread`, `browser_*`, `screen_*`, `record_screen`.
Not `bash` (Claude Code's own `Bash` runs commands; the shared shell is
Pi's) and not `run_subagent` (Claude Code's `Task`). A socket error comes
back as a tool result with `isError`; a screenshot as MCP image content.
Calls run concurrently.

Only the running main `claude` may call them. At each start of `claude`
the daemon makes a new token of 32 random bytes and puts it in that
process's MCP configuration, on descriptor 4; the token before is no
longer taken, and none is taken while no `claude` runs. A request
without the current token is refused with 401. Claude Code sent it on
every request (*seen*). The token is in no file, argument or
environment, and is in the redactor: it is only in the daemon's memory
and in that `claude`'s. An agent command runs as the same user as
`claude` and can reach the port, but not the token: it cannot read
`claude`'s descriptors (drained and closed), environment (no token) or
memory (Yama `ptrace_scope` 1, the default on Debian and Ubuntu, lets a
process attach only to its own descendants, and `claude` is the
commands' ancestor). With `ptrace_scope` 0 a process of the same user
could read `claude`'s memory, and the plan's token with it; the image
relies on the kernel's default. Subagents run inside the main `claude`
and use the same connection; the daemon refuses them the main agent's
tools when Claude Code asks permission (Approvals).

The server checks the token and then asks the daemon's socket from the
daemon's own process, which the socket takes as it takes root's tools
(socket.rs). The `item_id` a main-only method names is the tool call's
id: Claude Code passes it in `tools/call` as
`_meta["claudecode/toolUseId"]` (*seen*), the same id as the `tool_use`
the daemon read, so a call still claims one running tool call of the
right tool, once.

## Session and capsule

The transcript is `CLAUDE_CONFIG_DIR/projects/<cwd with every
non-alphanumeric as ->/<thread_id>.jsonl`, in the agent's home. A
capsule takes it in place of Pi's session log (manifest harness
`claude_code`, with the binary's version); a restore writes it back
under the project directory of the restored workspace, and the next
start resumes it. Nothing else of the config directory is kept, and the
token is never in it.

## Firewall

Nothing changes. The daemon's firewall (`firewall.rs`) refuses the cloud
metadata addresses to the agent user and closes the provider's own ports;
it has no list of allowed destinations. So on the plan `claude` reaches
`api.anthropic.com` and `platform.claude.com` directly, as any program
in the sandbox reaches the internet; no rule would be narrower without an
egress allowlist the sandbox does not have.

## Harness death

As under Pi: an exit that the daemon did not ask for ends the open turn
`failed` with `harness_crashed` (the inputs given back), and the process
is started again with `--resume` after a backoff. An exit the daemon
asked for (a credential switch, a model change) is not a death: the next
process starts at once.

Claude Code ends its session after a run that ended on an API error: it
exits with status 1, stdin still open, right after its error `result`
(2.1.352 against a fake API answering 400, 401, 403 and 404). So the end
of such a run is a restart the daemon asks for: the turn fails with the
API's error, the process is stopped on purpose and the next starts with
`--resume`, and no input is given to the process that is going. Counted
as deaths, three such errors in five minutes stopped the harness
(`harness_unavailable`) with the error itself out of sight.

## Not yet verified against the real service

Checked only against a fake Messages API with dummy tokens:

- The plan's limit with a real plan: the exact `rate_limit_event`,
  whether `resetsAt` is always present, and that Claude Code does not
  first spend usage credits the user turned on (decision 0032).
- That a session started on the plan resumes on a real key through the
  proxy (the fake accepted any history), and that the proxy's
  `count_tokens` route is what Claude Code calls.
- `authentication_failed` for a revoked or expired setup token, and
  token refresh against `platform.claude.com`.
- `CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR` is in the binary but not in
  Claude Code's documentation; decision 0032 names
  `CLAUDE_CODE_OAUTH_TOKEN`. If a later pin drops it, the fallback is
  that variable, readable by the agent's own commands.
- That the real service sends `isUsingOverage` and goes on after a
  `rejected` event when the user has usage credits; the daemon only
  switches when the run ends on the limit, which is safe either way.
- `permissions.disableBypassPermissionsMode` in `--settings` was not
  exercised (the empty `--setting-sources` already kept
  `bypassPermissions` out).
- The MCP server was checked against 2.1.346 with a stand-in server of
  the same shape (bearer header, 405 on `GET`, `server/discover`
  refused), not with the daemon's own.
- Prompt caching and usage on the plan; thinking display.
- Subagents (`Task`) and their `parent_tool_use_id` stream, compaction
  (`compact_boundary`), and `priority: "later"` messages within a long
  run were seen only in short runs.
- The image: the lockfile's integrity matches the registry, and
  `claude --version` runs in Debian under emulation; the full image was
  not built.
