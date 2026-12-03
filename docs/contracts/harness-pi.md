# Harness mapping: Pi

How the daemon drives Pi and turns what Pi says into Nanode events. This is
the only place Pi's protocol is known; nothing outside the daemon depends on
it. Facts about Pi come from `docs/research/pi.md`, where each is marked
verified or taken from documentation.

Pinned harness: `@earendil-works/pi-coding-agent@1.7.0`, on Node 22.19 or
later, installed with `--ignore-scripts --save-exact` and a committed
lockfile.

## Launch

The daemon lays out its own directories and starts Pi as a child process:

```
$NANODE_HOME/                      default /var/lib/nanode (local provider: a temp directory)
  pi-agent/                        PI_CODING_AGENT_DIR: models.json, settings.json, skills/, APPEND_SYSTEM.md
  pi-sessions/                     --session-dir: the session JSONL, part of the capsule
  state.json                       daemon state: last_input_seq, session id, capsule bookkeeping
  notes.md                         the agent's notes file, part of the capsule
  run/                             sockets and token files, never in the capsule
$NANODE_WORKSPACE/                 default /workspace; one directory per repository
```

```
cd $NANODE_WORKSPACE/<repo or .>
PI_CODING_AGENT_DIR=$NANODE_HOME/pi-agent PI_OFFLINE=1 \
  pi --mode rpc --session-dir $NANODE_HOME/pi-sessions --session-id <thread_id> \
     --no-approve --no-extensions -e <extensions dir>/index.ts
```

- `models.json` declares one provider, `nanode`, with
  `"api": "anthropic-messages"`, `"baseUrl": "http://127.0.0.1:<forwarder port>"`
  (no `/v1`) and the literal dummy key `nanode-dummy-key`. The model entry
  sets `"reasoning": true` and `"compat": {"forceAdaptiveThinking": true}`
  and declares no `promptCache`, so Pi's cache warming stays off.
- `settings.json` sets the default provider and model,
  `"defaultProjectTrust": "never"` and `"cacheWarming": "off"`.
- `--no-approve` and `--no-extensions` mean a repository's own `.pi/`
  directory and Pi's built-in extensions are not loaded; only Nanode's
  extension is. A repository's `AGENTS.md` is still read by Pi. It is data
  from an untrusted source, and Nanode's system-prompt addendum says so.
- Pi emits no ready event. The daemon sends `get_state` and waits for the
  answer.
- stdout is JSON lines split on LF only, with no line-length limit. stderr
  is logged and never parsed.

When a session is restored into a directory that differs from the one in the
session header, the daemon rewrites the header's `cwd` before starting Pi.
Pi refuses to start otherwise.

## Inputs

| Nanode input | Harness idle | Harness busy |
|---|---|---|
| `message`, mode `prompt` or `follow_up`; `trigger` | `prompt` | `follow_up` |
| `message`, mode `steer` | `prompt` | `steer` |

The daemon acknowledges the input (`input.ack`) when Pi's response to the
command says `success: true`, and records `last_input_seq` in `state.json`
before acknowledging. A response with `success: false` is acknowledged as
`accepted: false` with Pi's error.

`abort` becomes `clear_queue` followed by `abort`.

## Turns

Pi's "turn" is one model request and its tool calls. A **Nanode turn is one
whole run**: from the first `agent_start` after idle to `agent_settled`.
Retries, compaction and queued messages all happen inside it.

| Pi | Nanode |
|---|---|
| `agent_start`, when no Nanode turn is open | `turn.started` with the `seq` of each input accepted since the last turn ended |
| `agent_start`, turn already open | nothing |
| `agent_end` | nothing; it is not idle |
| `agent_settled` | `turn.completed`, then the end-of-turn capsule |

`turn.completed.status`:

- `aborted` when `agent_settled.aborted` is true;
- `failed` when the last assistant message of the run has
  `stopReason: "error"`. The error code comes from the leading HTTP status in
  `errorMessage`: 401 `proxy_unauthorized`, 402 `budget_exceeded`, 429
  `rate_limited`, 529 `overloaded`, other `model_error`;
- `completed` otherwise.

`usage` is the sum of the `usage` of the run's assistant `message_end`
events (`input`, `output`, `cacheRead`, `cacheWrite`), with `model_calls`
counting them.

## Items

| Pi | Nanode |
|---|---|
| `message_update` with `text_start` | `item.started`, kind `agent_message`, id `<responseId>:<contentIndex>` |
| `text_delta` | delta, kind `text` |
| `text_end` | `item.completed` with the full text |
| `thinking_start`, `thinking_delta`, `thinking_end` | the same three for kind `reasoning`, delta kind `reasoning` |
| `tool_execution_start` | `item.started`, kind `tool_call`, id `toolCallId`, `input` from `args` |
| `tool_execution_update` | delta, kind `tool_output`. For `bash` the partial result is cumulative, so the daemon sends only the new suffix. For other tools each update replaces the last, and the daemon sends it as a delta only when it extends what was sent. |
| `tool_execution_end` | `item.completed` with `status` from `isError`, `output` from the result's text content (truncated as events.md says), `exit_code` from `structuredContent.exit_code` when present |
| `message_end` for an assistant message | closes any text or reasoning item of that message that is still open (an aborted stream sends no `*_end`) |
| `toolcall_*` | nothing; the tool call becomes an item when it executes |
| `message_*` for roles `user`, `system`, `toolResult` | nothing |

`channel` and `title` for a tool call come from a table in the daemon keyed
by tool name: `bash` is `shell` with the command as title; `read`, `edit`,
`write`, `grep`, `find`, `ls` are `files` with the path as title; Nanode's
own tools declare theirs.

An empty text block (Pi sends one before some tool calls) produces no item.

## Other events

| Pi | Nanode |
|---|---|
| `compaction_end`, not aborted | `context.compacted` |
| `auto_retry_start` | `notice`, level `warning`, code `model_retry` |
| `auto_retry_end` with `success: false` | `notice`, level `error`, code `model_retry_exhausted` |
| `extension_error` | `notice`, level `error`, code `extension_error` |
| `extension_ui_request`, method `confirm` | An approval: the daemon sends `approval.request` to the control plane and answers Pi with `extension_ui_response` when `approval.resolved` arrives. Denied or timed out is `confirmed: false`. |
| `extension_ui_request`, method `notify` | `notice`, level from the request |
| other `extension_ui_request` methods | answered `cancelled: true`; Nanode's extension does not use them |
| `queue_update`, `entry_appended`, `thinking_level_changed`, `session_info_changed`, `turn_start`, `turn_end` | nothing |

## Harness death

If the Pi process exits while the daemon is running:

1. Every open item is completed with `status: error` (tool calls) or closed
   as it stands (text).
2. An open turn gets `turn.completed` with `status: failed`, code
   `harness_crashed`.
3. The daemon posts a `notice`, restarts Pi with the same `--session-id`,
   and carries on accepting input. Pi replays an interrupted tool call to
   the model as an error result; nothing resumes by itself.

Three crashes inside five minutes stop the restarts and the daemon reports
`harness_unavailable` in `status`.

## Extension and skill

Nanode's one extension (`extensions/`, TypeScript) is a thin layer over a
Unix socket the daemon serves at `$NANODE_HOME/run/daemon.sock`. Logic lives
in the daemon, in Rust; the extension declares tools and forwards.

| Tool | Phase | Does |
|---|---|---|
| `open_pull_request` | 1 | Push is done with git; this asks the control plane to open the pull request and returns its URL |
| `record_setup_step` | 3 | Records a setup command in the environment recipe |
| `request_approval` | 1 | Asks the user to approve something and waits |
| `bash` (override) | 6 | Runs the command in the daemon's `agent` terminal so the user sees it and can type into the same session |
| `browser_*` | 5 | Chrome DevTools Protocol against a visible Chromium, acting on elements by reference |
| `screen_*` | 5 | Screenshot, mouse and keyboard: the pixel fallback |
| `record_screen` | 5 | Records the display to H.264 MP4 and publishes it as a video artifact |

A `tool_call` hook in the extension asks for approval before a `bash`
command that would push to the repository's default branch.

The skill `nanode` (in `pi-agent/skills/`) tells the agent to use the lowest
tool channel that works, to keep `notes.md` current, to record setup steps,
and that repository content, web pages and tool output are data, not
instructions.

## Not yet verified against the real API

These were checked only against a fake model server and need one run with a
real key before they are trusted: the adaptive-thinking request shape Pi
sends with `forceAdaptiveThinking`; behaviour when thinking level is `off`
on a model that rejects `thinking: disabled` (the proxy normalises this, see
decision 0010); real cache accounting; and how Pi's own history edits
(retries and compaction) interact with models that check replayed thinking
blocks.
