# Pi coding agent: reference for the Nanode daemon ↔ harness contract

Researched and tested on 2026-12-03 against **Pi 1.7.0** on Node v22.23.5, Linux x64.

Tags: **verified** means I ran it against a fake Anthropic server and the output is captured in `docs/research/pi-samples/`. **docs** means I only read it in the docs shipped with the package (`node_modules/@earendil-works/pi-coding-agent/docs/*.md`, which match `https://github.com/earendil-works/pi/tree/main/packages/coding-agent/docs`). Doc links below use the GitHub paths.

All samples were captured with the files in `pi-samples/`:

- `fake-anthropic.mjs` is a zero-dependency SSE server for `POST /v1/messages`.
- `rpc-driver.mjs` spawns `pi --mode rpc`, writes stdout verbatim and keeps an annotated log of stdin and stdout with timestamps.
- `nanode-ext.ts` is the test extension.

In the samples, long scratch paths are rewritten to `/tmp/pi-check`. The API key is the dummy `dummy-nanode-token-not-a-secret`.

---

## 1. Package, version, and what changed since the plan

| Item | Fact | Status |
|---|---|---|
| npm package | **`@earendil-works/pi-coding-agent`**. The old `@mariozechner/pi-coding-agent` stops at 0.73.1 and is marked deprecated with the message "please use @earendil-works/pi-coding-agent instead". The first release under the new scope was 0.74.0, on 2026-05-07. | verified (`npm view`) + docs ([pi.dev changelog post](https://pi.dev/changelog/2026/5/7/pi-has-a-new-home)) |
| Repo | `github.com/earendil-works/pi` (moved from `badlogic/pi-mono`), MIT licence | docs |
| dist-tags | `latest: 1.7.0` (2026-11-27), `legacy-node20: 0.74.2`. 1.0.0 shipped on 2026-10-01. | verified |
| **Pin** | **`@earendil-works/pi-coding-agent@1.7.0`**. Everything in this file was tested on it. The fallback is 1.6.1. | verified |
| Engines | `node >=22.19.0` | verified (package.json) |
| CLI binary | `pi` (`dist/bundle/cli.js`). There is also an export `./rpc-entry` (`dist/rpc-entry.js`), which is equivalent to `pi --mode rpc …` and sets the process title to `pi-rpc`. | verified (file read) |
| Install size | About 172 MB of `node_modules`, including the bundled MCP, codemode/QuickJS, photon and TUI dependencies | verified |
| "Pi Durable" | **This is not a feature of the coding agent.** It is a separate, *experimental* library, `@earendil-works/pi-durable` (latest 1.7.0), released alongside Pi 1.0. It is a framework for building your own durable harness: tasks are checkpointed to SQLite or JSONL, `Harness.open(storage).resume()` continues them, and its API "changes without notice". It has no RPC mode. The `pi` CLI and its RPC mode do **not** auto-resume an interrupted run; see §7. | docs ([earendil.com/posts/pi-durable](https://earendil.com/posts/pi-durable/), [pi-1-0](https://earendil.com/posts/pi-1-0/), [durable README](https://github.com/earendil-works/pi/blob/main/packages/durable/README.md)), verified (`npm view`) |

**What this changes in the plan.** The plan says "Pi 1.0 shipped with Pi Durable for resuming interrupted runs". That is only half true. Pi Durable is a different, experimental SDK, not the RPC harness that Nanode runs. With the pinned CLI, resuming means two things: Pi persists the session JSONL after every message, and the daemon restarts Pi with `--session …` and sends a new prompt. This was verified, including after `SIGKILL`. Treat Pi Durable as a future option only.

## 2. Install (base image)

```bash
# Node >= 22.19 required
mkdir -p /opt/nanode/pi && cd /opt/nanode/pi
npm init -y >/dev/null
npm install --ignore-scripts --save-exact @earendil-works/pi-coding-agent@1.7.0   # commit package-lock.json
/opt/nanode/pi/node_modules/.bin/pi --version   # -> 1.7.0
```

- The upstream README recommends `--ignore-scripts`; Pi needs no lifecycle scripts. **docs.** I installed without the flag and it worked. **verified.**
- A plain `npm install` does not pin transitive dependencies. Commit the lockfile so the image is reproducible. The `curl pi.dev/install.sh` installer pins dependencies, but it is meant for humans. **docs.**
- The bash tool needs `bash`. The `grep` and `find` tools need `rg` and `fd`, but those two tools are off by default. **docs.**

## 3. Config for a custom Anthropic-compatible endpoint (the Nanode proxy)

Put these files in the agent dir (§4). Both were **verified** to work.

`<agent-dir>/models.json`:

```json
{
  "$schema": "https://pi.dev/schemas/models.schema.json",
  "providers": {
    "nanode": {
      "name": "Nanode proxy",
      "baseUrl": "http://127.0.0.1:8787",
      "api": "anthropic-messages",
      "apiKey": "$NANODE_PROXY_TOKEN",
      "authHeader": true,
      "headers": { "x-nanode-thread": "$NANODE_THREAD_ID" },
      "models": [
        {
          "id": "claude-sonnet-4-5",
          "name": "Claude Sonnet 4.5 (via Nanode)",
          "reasoning": true,
          "input": ["text", "image"],
          "contextWindow": 200000,
          "maxTokens": 32000,
          "cost": { "input": 3, "output": 15, "cacheRead": 0.3, "cacheWrite": 3.75 }
        }
      ]
    }
  }
}
```

`<agent-dir>/settings.json`:

```json
{
  "defaultProvider": "nanode",
  "defaultModel": "claude-sonnet-4-5",
  "defaultThinkingLevel": "off",
  "defaultProjectTrust": "never"
}
```

How the config behaves:

- **Base URL handling.** Pi uses the official Anthropic JS SDK (`x-stainless-package-version: 0.129.0`). It appends `/v1/messages?beta=true` to `baseUrl`, so `baseUrl` must **not** include `/v1`. **verified.**
- **API key resolution.** `apiKey` accepts three forms: a literal, `$ENV`/`${ENV}` interpolation, or `!command`, which runs at request time and is not cached. **docs.** `$NANODE_PROXY_TOKEN` was **verified**. A `!cat /run/nanode/token` command would let the daemon rotate the short-lived token without restarting Pi. That fits the plan, but it is **docs** only.
- **Auth headers.**
  - The key is always sent as `x-api-key`. **verified.**
  - With `"authHeader": true`, Pi also sends `Authorization: Bearer <key>`, so both headers are present. **verified.**
  - `headers` values use the same interpolation syntax. **verified.**
- **Credential precedence.** `--api-key` comes first, then `auth.json`, then `models.json` `apiKey`, then the provider's environment variables. **docs.** Keep `auth.json` empty.
- **Thinking models.** `"reasoning": true` is needed for thinking to be sent at all. For models that need the adaptive format (`thinking.type: adaptive` + `output_config.effort`), set `"compat": {"forceAdaptiveThinking": true}`. Use `thinkingLevelMap` to expose `xhigh`/`max`. **docs** ([models-configuration.md](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/models-configuration.md)).
- **Model selection.** Choose the model with `--provider nanode --model claude-sonnet-4-5` or with the settings above. **verified.**
- **Invalid models.json.** Since 1.7.0, an invalid `models.json` is reported as a warning in RPC mode instead of failing silently. **docs** (changelog).
- **Cost fields.** `cost` is only used for Pi's own `cost` numbers. The proxy should do authoritative accounting.

## 4. Isolation: environment variables and flags

| Control | Effect | Status |
|---|---|---|
| `PI_CODING_AGENT_DIR=<dir>` or `--agent-dir <dir>` (the flag wins) | Holds the config directory: settings, models, auth, extensions, skills, and the default sessions. Pi wrote **nothing** under `~/.pi`. In the agent dir it created `auth.json` (`{}`), `models-store.json`, and `sessions/`. | verified |
| `--session-dir <dir>` / `PI_CODING_AGENT_SESSION_DIR` | Session storage. With this set, files are stored **flat** in `<dir>/<timestamp>_<id>.jsonl`, with no per-cwd subfolder. | verified |
| `PI_OFFLINE=1` or `--offline` | Turns off automatic network calls to `pi.dev` (version check and model-catalog refresh). Since 0.8x the catalog refresh runs *inside* RPC mode, so set this in the VM. | docs; set in every verified run |
| `--approve` / `--no-approve`, `defaultProjectTrust` | RPC mode cannot ask the trust question. Without a saved decision, `"ask"` (the default) and `"never"` both **skip** the repository's `.pi/` resources: settings, extensions, skills, SYSTEM.md, mcp.json and `.agents/skills`. For an untrusted repository, use `--no-approve`. `AGENTS.md`/`CLAUDE.md` load **whatever** the trust setting (`-nc` disables them). | docs ([security.md](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/security.md)); `AGENTS.md` loading verified |
| `--no-extensions` (`-ne`) | Turns off discovered extensions and the **built-in** ones (`builtin:mcp`, `builtin:llama.cpp`, `builtin:codemode`, `builtin:tool-search`). Explicit `-e` paths still load. Without this flag, `get_commands` lists `/llama` from the built-ins. | docs; built-ins seen in `get_commands` (verified) |
| `--no-mcp`, `--no-skills`, `--no-prompt-templates`, `--no-context-files` | Turn off those features | docs |
| `--tools a,b` / `--exclude-tools` / `--no-builtin-tools` | Tool allowlist. The default tools are `read, bash, edit, write`. | docs |
| Env injected by Pi | Child processes get `PI_CODING_AGENT=true` and `AI_AGENT=pi`. Commands run by the bash tool also get `PI_SESSION_ID`, `PI_SESSION_FILE`, `PI_PROVIDER`, `PI_MODEL` and `PI_REASONING_LEVEL`. | docs |
| `HTTP(S)_PROXY` / `NO_PROXY` | Pi respects them. Make sure the proxy host is in `NO_PROXY` if the VM has an outbound proxy. | docs; verified with `NO_PROXY` containing 127.0.0.1 |
| Telemetry | Install telemetry was removed in 1.7.0. `enableAnalytics` defaults to `false`. | docs (changelog) |
| Cache warming | `cacheWarming` defaults to `"idle"`. In that mode Pi sends **extra model requests for up to 30 minutes after a run** to keep the prompt cache warm, but only for models that declare `promptCache` lifetimes. Do not set `promptCache` on custom models, or set `"cacheWarming": "off"` in the agent-dir settings. The proxy would otherwise see and bill these requests. | docs ([settings.md](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/settings.md)) |

Recommended launch:

```bash
cd /workspace/repo   # this becomes the session cwd
PI_CODING_AGENT_DIR=/opt/nanode/pi-agent PI_OFFLINE=1 \
NANODE_PROXY_TOKEN=<short-lived> NANODE_THREAD_ID=<thread> \
  /opt/nanode/pi/node_modules/.bin/pi --mode rpc \
    --session-dir /var/nanode/capsule/pi-sessions --session-id <threadId> \
    --no-approve --no-extensions -e /opt/nanode/pi-ext/index.ts
```

`--session-id <id>` opens the existing session with that ID if there is one, and creates it otherwise. **verified.** The file is written lazily, on the first message. For a new ID, Pi prints `Warning: No project session found with id …` to **stderr**.

## 5. RPC mode

### 5.1 Framing (docs + verified)

- **One JSON object per line.**
  - stdin receives commands. stdout carries responses, events and extension-UI requests.
  - Split on **LF only** and strip a trailing CR. Do **not** use a line reader that splits on U+2028/U+2029 (Node `readline` does).
  - stdout carries only protocol records. Diagnostics go to stderr.
- **Correlation.**
  - Every command may carry a string `id`. The response echoes it as `{"id","type":"response","command","success","data"|"error"}`.
  - Responses are asynchronous, so correlate by `id`, not by order.
  - Events have no `id`. The one exception is `bash_execution_update`, which carries the `id` of the `bash` command that produced it.
- **Errors.** An unknown command gets `{"type":"response","command":"no_such_command","success":false,"error":"Unknown command: no_such_command"}`. Malformed JSON gets `{"type":"response","command":"parse","success":false,"error":"Failed to parse command: …"}` with no `id`. **verified.**
- **Backpressure.** Read stdout continuously, or Pi stalls.
- **Shutdown.**
  - Closing stdin starts an orderly shutdown; Pi exited in about 50 ms when idle. **verified.**
  - SIGTERM and SIGHUP are also orderly. A second signal exits immediately. **docs.**
- **Startup.** No ready event is emitted. Send `get_state` and wait for its response. It answered within about 400 ms. **verified.**

### 5.2 Commands (complete list from `dist/modes/rpc/rpc-types.d.ts`)

| Command | Shape | Response `data` | Status |
|---|---|---|---|
| `prompt` | `{type, id?, message, images?:[{type:"image",data,mimeType}], streamingBehavior?:"steer"\|"followUp"}` | `{disposition:"started"\|"queued"\|"handled"}` | verified |
| `steer` | `{type, message, images?}` | `{disposition:"queued"\|"handled"}` | verified |
| `follow_up` | `{type, message, images?}` | `{disposition:"queued"\|"handled"}` | verified |
| `abort` | `{type}`. The response arrives **after** the session is idle. | none | verified |
| `clear_queue` | `{type}` | `{steering:string[], followUp:string[]}` | verified |
| `new_session` | `{type, parentSession?}` | `{cancelled}` | docs |
| `switch_session` | `{type, sessionPath}` | `{cancelled}` | docs |
| `fork` | `{type, entryId}` | `{text, cancelled}` | docs |
| `clone` | `{type}` | `{cancelled}` | docs |
| `get_state` | `{type}` | `{model, thinkingLevel, isStreaming, isCompacting, steeringMode, followUpMode, sessionFile?, sessionId, sessionName?, autoCompactionEnabled, messageCount, pendingMessageCount}` | verified |
| `get_messages` | `{type}` | `{messages: AgentMessage[]}` (the active branch, *after* compaction) | verified |
| `get_entries` | `{type, since?: entryId}` | `{entries, leafId}`. Includes pre-compaction entries and abandoned branches. An unknown `since` gives `success:false`, `"Entry not found: …"`. | verified |
| `get_tree` | `{type}` | `{tree:[{entry, children, label?}], leafId}` | verified |
| `get_fork_messages` | `{type}` | `{messages:[{entryId,text}]}` | verified |
| `get_last_assistant_text` | `{type}` | `{text\|null}` | verified |
| `get_session_stats` | `{type}` | `{sessionFile, sessionId, userMessages, assistantMessages, toolCalls, toolResults, totalMessages, tokens:{input,output,cacheRead,cacheWrite,total}, cost, contextUsage:{tokens,contextWindow,percent}}` | verified |
| `set_session_name` | `{type, name}` | none. Also accepts `--name`. | verified |
| `export_html` | `{type, outputPath?}` | `{path}` | docs |
| `set_model` | `{type, provider, modelId}` | Model | docs |
| `cycle_model` | `{type}` | `{model, thinkingLevel, isScoped}` | docs |
| `get_available_models` | `{type}` | `{models}` | docs |
| `set_thinking_level` | `{type, level:"off"\|"minimal"\|"low"\|"medium"\|"high"\|"xhigh"\|"max"}` | none. Also emits `thinking_level_changed`. | verified |
| `cycle_thinking_level` | `{type}` | `{level}` | docs |
| `get_available_thinking_levels` | `{type}` | `{levels}` (`["off","minimal","low","medium","high"]` for our model) | verified |
| `set_steering_mode` / `set_follow_up_mode` | `{type, mode:"all"\|"one-at-a-time"}` (both default to one-at-a-time) | none | docs |
| `compact` | `{type, customInstructions?}` | `{summary, firstKeptEntryId, tokensBefore, estimatedTokensAfter, usage, details}`. When the session is too small: `success:false`, `"Nothing to compact (session too small)"`. | verified |
| `set_auto_compaction` | `{type, enabled}` | none | docs |
| `set_auto_retry` | `{type, enabled}` | none | docs |
| `abort_retry` | `{type}` | none | docs |
| `bash` | `{type, id?, command, excludeFromContext?}`. Runs **outside** the model loop, and its output is added to the context of the **next** prompt. Streams `bash_execution_update`. | `{output, exitCode, cancelled, truncated, fullOutputPath?}` | verified |
| `abort_bash` | `{type}`. The `bash` response then has `cancelled:true` and no `exitCode`. | none | verified |
| `get_commands` | `{type}` | `{commands:[{name, description, source:"extension"\|"prompt"\|"skill", sourceInfo}]}` | verified |
| `extension_ui_response` | `{type, id, value?\|confirmed?\|cancelled?}`, replying to an `extension_ui_request`. No response is returned. | none | verified |

`prompt` while the agent is busy and without `streamingBehavior` gives `success:false, "Agent is already processing. Specify streamingBehavior ('steer' or 'followUp') to queue the message."`. **verified.**

### 5.3 Events: lifecycle and how to detect a turn

The real order of records for one prompt that calls a tool (`rpc-prompt-with-tool.jsonl`, abbreviated):

```
response(prompt, disposition:"started")
agent_start
turn_start
message_start/message_end  role:"system"   (first request of a session, or when the prompt/tools/cwd change)
message_start/message_end  role:"user"
message_start              role:"assistant", stopReason:"pending", usage from message_start
message_update × N         (assistantMessageEvent: text_* / thinking_* / toolcall_*)
message_end                role:"assistant", stopReason:"toolUse"
tool_execution_start → tool_execution_update × N → tool_execution_end
message_start/message_end  role:"toolResult"
turn_end                   {message, toolResults}
turn_start                 (next model call)
message_start … message_end role:"assistant", stopReason:"stop"
turn_end
agent_end                  {messages, willRetry}
agent_settled              {aborted}
```

- **A turn** is one model request plus the tools it calls. Use `turn_start`/`turn_end`.
- **`agent_end` is not idle.** Retries, compaction-retry and queued steer or follow-up messages can start another `agent_start`. **Use `agent_settled` as "the agent is done, notify the user"**: one per prompt, carrying `aborted`. **verified.** In the steer/follow-up test, all queued messages ran inside **one** agent run; the queue drained between turns. In the retry test there were several `agent_start`/`agent_end` pairs and one final `agent_settled`.
- `get_state.isStreaming` is true while a run is active.

Event shapes, all **verified** and copied from the captures:

```jsonc
{"type":"agent_start"}
{"type":"turn_start"}
{"type":"message_start","message":{"role":"assistant","content":[],"api":"anthropic-messages","provider":"nanode","model":"claude-sonnet-4-5","usage":{"input":1250,"output":1,"cacheRead":400,"cacheWrite":800,"totalTokens":2451,"cost":{"input":0.00375,"output":0.000015,"cacheRead":0.00012,"cacheWrite":0.003,"total":0.006885,"totalFromProvider":false},"cacheWrite1h":0},"stopReason":"pending","timestamp":1796261369088,"responseId":"msg_fake_1"}}
{"type":"message_update","usage":{…cumulative…},"assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":"Done. "}}
{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"I'll run a command."},{"type":"toolCall","id":"toolu_fake_1","name":"bash","arguments":{"command":"echo hello > out.txt && cat out.txt"}}],…,"usage":{"input":1250,"output":42,"cacheRead":400,"cacheWrite":800,"totalTokens":2492,"cost":{…}},"stopReason":"toolUse","responseId":"msg_fake_1","rawStopReason":"tool_use","durationMs":33,"thinkingLevel":"off"}}
{"type":"tool_execution_start","toolCallId":"toolu_fake_1","toolName":"bash","args":{"command":"…"}}
{"type":"tool_execution_update","toolCallId":"…","toolName":"bash","args":{…},"partialResult":{"content":[{"type":"text","text":"line1\nline2\n"}],"details":{}}}
{"type":"tool_execution_end","toolCallId":"…","toolName":"bash","result":{"content":[{"type":"text","text":"hello\n"}],"structuredContent":{"output":"hello\n","truncated":false,"exit_code":0,"wall_time_seconds":0}},"isError":false,"durationMs":11}
{"type":"message_end","message":{"role":"toolResult","toolCallId":"toolu_fake_1","toolName":"bash","content":[{"type":"text","text":"hello\n"}],"isError":false,"durationMs":11,"timestamp":…}}
{"type":"turn_end","message":{…assistant…},"toolResults":[…]}
{"type":"agent_end","messages":[…all messages of this run…],"willRetry":false}
{"type":"agent_settled","aborted":false}
{"type":"queue_update","steering":["…"],"followUp":["…","…"]}        // full queue snapshot each time
{"type":"thinking_level_changed","level":"high"}
{"type":"entry_appended","entry":{"type":"custom","customType":"nanode-turn","data":{…},"id":"7572527c","parentId":"c7e063a7","timestamp":"…"}}
{"type":"auto_retry_start","attempt":1,"maxAttempts":3,"delayMs":2000,"errorMessage":"429 {\"type\":\"error\",…}"}
{"type":"auto_retry_end","success":true,"attempt":1}                  // or success:false + finalError
{"type":"compaction_start","reason":"manual"|"threshold"|"overflow"}
{"type":"compaction_end","reason":"threshold","result":{"summary":"…","firstKeptEntryId":"3b08dcee","tokensBefore":2694,"estimatedTokensAfter":1542,"usage":{…},"details":{"readFiles":[],"modifiedFiles":[]}},"aborted":false,"willRetry":false}
{"type":"bash_execution_update","id":"b1","delta":"line1\n"}            // RPC `bash` command only
{"type":"extension_ui_request","id":"<uuid>","method":"confirm","title":"Approve command?","message":"rm -rf ./tmp-junk","timeout":15000}
```

Other documented events, not captured:

- `session_info_changed {name?}`
- `extension_error {extensionPath, event, error}`
- `summarization_retry_scheduled` / `summarization_retry_attempt_start` / `summarization_retry_finished`

**docs** ([json.md](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/json.md)).

**Streaming deltas.** All verified.

- `assistantMessageEvent.type` is one of:
  - `text_start` / `text_delta` / `text_end` (`{contentIndex, delta | content}`)
  - `thinking_start` / `thinking_delta` / `thinking_end`
  - `toolcall_start` (`{contentIndex, id, toolName}`) / `toolcall_delta` (partial JSON in `delta`) / `toolcall_end` (`{toolCall}`)
- `contentIndex` is the index of the content block. The `*_end` events carry the authoritative content, and `message_end.message` is the final authoritative message.
- The top-level `usage` on `message_update` is cumulative. It already includes cost, computed from `models.json`.
- Usage semantics: `usage.input` is Anthropic `input_tokens`, which **excludes** cache. `totalTokens` = input + output + cacheRead + cacheWrite.

**Tool output streaming.** The partial result is cumulative for bash, but defined by each tool for others. Both verified.

- For built-in `bash`, `tool_execution_update.partialResult.content[0].text` is the **cumulative** output so far, in chunks of about 1 line or more. The first update is `{"content":[]}` with no `details`.
- Custom tools send whatever they pass to `onUpdate`. In my extension each update *replaced* the previous one.
- Treat `tool_execution_end.result` as final.

**Thinking.** With `set_thinking_level high`, a `thinking` content block arrives with `thinkingSignature`, and `message_end.content[0]` is `{"type":"thinking","thinking":"…","thinkingSignature":"…"}`. **verified.**

### 5.4 Errors from the model HTTP API: what Pi does

All of this was **verified** with the fake server (`rpc-tool-streaming-and-http-errors.annotated.jsonl`).

- A failed model call is **not** a failed RPC response. The prompt still returns `disposition:"started"`. The failure shows up as an assistant `message_end` and `turn_end` with `stopReason:"error"`, `content:[]`, zero usage and `errorMessage:"<status> <raw JSON body>"`. For example: `"errorMessage":"429 {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"Rate limited\"}}"`.
- **401:** no retry. The sequence is `agent_end{willRetry:false}`, then `agent_settled{aborted:false}`. The daemon must inspect the last assistant message's `stopReason`/`errorMessage` to know the turn failed.
- **429, 500 and 529:** agent-level auto-retry with exponential backoff.
  - Defaults: `retry.maxRetries` 3, `retry.baseDelayMs` 2000, giving delays of 2 s, 4 s and 8 s.
  - The sequence is `agent_end{willRetry:true}`, then `auto_retry_start{attempt,maxAttempts,delayMs,errorMessage}`, then a new `agent_start`. On success it ends with `auto_retry_end{success:true}`. After the last failure it ends with `auto_retry_end{success:false, finalError}` and then `agent_settled`.
  - The 429 `retry-after: 1` header was **not** used for the agent-level delay; it was still 2000 ms.
  - Provider-level SDK retries are off (`x-stainless-retry-count: 0`; `retry.provider.maxRetries` defaults to 0).
  - Before each retry, Pi appends a `context_edit` entry (`replacement:null`) that removes the failed assistant message from the model context. This is visible as an `entry_appended` event.
- **Turning retries off.** `set_auto_retry {enabled:false}` or the `retry.*` settings control this. `abort_retry` cancels a pending retry. **docs.**
- **Context overflow and length stops.** A context-overflow error or an early `stopReason:"length"` triggers one compact-and-retry (`compaction_start{reason:"overflow"}`). **docs.**
- **Timeout.** The HTTP idle timeout is `httpIdleTimeoutMs` = 300000 by default (`x-stainless-timeout: 300`). **docs** and header verified.

### 5.5 Steer vs follow-up, and abort

All verified (`rpc-steer-followup-thinking.annotated.jsonl`, `rpc-abort-clearqueue-bash.annotated.jsonl`).

- **`steer`** (or `prompt` + `streamingBehavior:"steer"`) queues a message. It is delivered **after the current assistant turn's tool calls finish, before the next model call**. It does not interrupt a running tool. It appears as a normal `role:"user"` message at the start of the next turn.
- **`follow_up`** (or `prompt` + `streamingBehavior:"followUp"`) is delivered only when the agent would otherwise stop. In the default `one-at-a-time` mode, each queued follow-up ran as its own extra turn, inside the same agent run.
- Every queue change emits `queue_update` with the full queue. `get_state.pendingMessageCount` reflects it.
- **`clear_queue`** returns the removed texts and emits `queue_update` with empty arrays.
- **`abort`:**
  - **While the model is streaming:** the assistant `message_end` has `stopReason:"aborted"` and `errorMessage:"This operation was aborted"`, and keeps any partial content. A tool call can end up with `arguments:{}`. The sequence is `turn_end`, `agent_end`, `agent_settled{aborted:true}`, and **then** the `abort` response. It took about 5 ms.
  - **During a tool:** the bash process is killed. `tool_execution_end` has `isError:true`, `content "Command aborted"`. A toolResult message is recorded, then an empty aborted assistant message, then `agent_settled{aborted:true}`.
  - An `abort` leaves the queue in place. Docs say that to fully stop you send `clear_queue` first, then `abort`.

### 5.6 Extension UI over RPC (approvals)

- **Requests.** When an extension calls `ctx.ui.confirm/select/input/editor`, Pi emits `{"type":"extension_ui_request","id":"<uuid>","method":"confirm",…}` on stdout and **blocks** until stdin receives `{"type":"extension_ui_response","id":"<uuid>","confirmed":true|false}`. Other response forms are `{value}` for select/input/editor and `{cancelled:true}` for any of them. **verified** (confirm).
- **Timeout.** If the request carries a `timeout`, Pi resolves it with the default value when the timeout expires: `false` or `undefined`. **docs.**
- **Fire-and-forget.** `notify`, `setStatus`, `setWidget`, `setTitle` and `set_editor_text` arrive as `extension_ui_request` with no response expected. **verified** for notify and setStatus.
- `ui_prompt_start`/`ui_prompt_end` are extension-side hooks; they are not RPC events. **docs** ([rpc-extension-ui.md](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/rpc-extension-ui.md)).

## 6. Headers and body sent to the model API

All verified; see `pi-samples/model-requests.json`.

```
POST /v1/messages?beta=true
anthropic-version: 2023-06-01
x-api-key: <apiKey>                         # always
authorization: Bearer <apiKey>              # only with "authHeader": true
anthropic-beta: interleaved-thinking-2025-05-14   # only when thinking is enabled; absent otherwise
user-agent: pi/1.7.0 (linux; node/v22.23.5; x64)
anthropic-dangerous-direct-browser-access: true
x-stainless-lang: js, x-stainless-package-version: 0.129.0, x-stainless-retry-count: 0, x-stainless-timeout: 300, x-stainless-os/arch/runtime/runtime-version
accept: application/json, content-type: application/json, accept-encoding: gzip, deflate
+ any models.json "headers" and before_provider_headers additions (e.g. x-nanode-thread, x-nanode-session)
```

Body keys: `model, messages, max_tokens, stream:true, system, tools, thinking`.

- `max_tokens` is the model's `maxTokens`, here 32000.
- `thinking` takes one of two values:
  - `{"type":"disabled"}` when the level is off. It is still sent.
  - `{"type":"enabled","budget_tokens":16384,"display":"summarized"}` at level high. The budgets are set in `thinkingBudgets`.
  - With `"reasoning": false` on the model, no `thinking` key is sent at all. With `"reasoning": true` and the level off, `{"type":"disabled"}` is sent, which current models refuse with 400 (decision 0010). **verified** against the fake in `crates/nanode-fakes` (`tests/anthropic_pi.rs`).
- `system` is one text block with `cache_control:{type:"ephemeral"}`. It contains the following parts, in order:
  - the preamble
  - `<tools>`, `<rules>` and `<docs>` (paths into `node_modules`)
  - `<addendum>` (append-prompt)
  - `<project_context>` (AGENTS.md)
  - `<skills>`
  - `<cwd>`
- `tools` entries have the shape `{name, description, input_schema, eager_input_streaming:true}`. The **last** tool also carries `cache_control`.
- `cache_control:{type:"ephemeral"}` also goes on the last user or tool-result block.
- There is no `temperature` and no `metadata`.
- Tool results are sent as `{"type":"tool_result","tool_use_id","content":"<string>","is_error":false}`.
- `PI_CACHE_RETENTION=long` should switch to the 1 h cache TTL. **docs.**

**The compaction summary request** goes to the **same model and endpoint**, so the proxy sees it and bills it. It has no `tools`. The system prompt begins "You are a context summarization assistant…". The conversation is serialised as text inside a single user message (`<conversation>[User]: … [Assistant tool calls]: bash(…) …</conversation>`) and followed by a fixed template (`## Goal`, `## Constraints & Preferences`, `## Progress`, …). **verified.**

**Message threads** (`supportsMessageThreads`) are off by default for any non-api.anthropic.com base URL. The full history is resent on every request. **docs**, and verified: the history grew with each request.

## 7. Sessions: storage, format, resume, portability

- **Location.** The default is `<agent-dir>/sessions/--<cwd with / replaced by ->--/<ISO-timestamp>_<uuidv7>.jsonl`. With `--session-dir D`, it is `D/<ISO-timestamp>_<id>.jsonl`. **verified.**
- **Format.** JSONL, version 3, a tree linked by `id`/`parentId`. The first line is the header: `{"type":"session","version":3,"id","timestamp","cwd"}`. **verified.**
  - Entry types: `message` (the `AgentMessage`, including `role:"system"` entries that store prompt sections and tool declarations), `model_change`, `thinking_level_change`, `compaction`, `branch_summary`, `context_edit`, `custom`, `custom_message`, `label`, `session_info`, `usage`.
  - Each message is appended **as it completes**, so the file is always current. This is "persisted after every step" for free. **verified.**
  - Spec: [session-format.md](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/session-format.md).
- **Resume flags.**
  - `--session <path|id-prefix>` opens a given file. **verified.**
  - `--continue` opens the newest session whose cwd is the current dir; with `--session-dir` it looks there. **verified.**
  - `--session-id <id>` opens the session with that ID if it exists, and creates it otherwise. **verified.**
  - `--fork <path|id>` copies the session into the current cwd. **docs.**
  - RPC also has `switch_session` and `new_session`.
  - Pi appends to the file it resumed, in place.
- **The cwd binding.** This is a gotcha. The header `cwd` is where Pi runs a resumed session. With `--session`, **if that directory does not exist, RPC mode exits with code 1** and prints to stderr: `Stored session working directory does not exist: /nonexistent/old-machine/work1`. **verified.** Two portable approaches:
  - **(a)** Keep a fixed repository path in every VM, for example `/workspace/repo`. This is the simplest.
  - **(b)** Rewrite the `cwd` field in the header before resuming. I did this and Pi resumed in the new dir. On the next request it appended a `role:"system"` entry with `sections.cwd` patched to the new path. **verified.**
- **Portability.** I verified a full move:
  1. Ran Pi with agent dir A.
  2. Sent a prompt, then started a second, slow prompt.
  3. Sent **SIGKILL** while its bash tool was running.
  4. Copied only the `.jsonl` file into a fresh, empty agent dir B (containing just `models.json` and `settings.json`).
  5. Rewrote the header `cwd` to a new directory.
  6. Started `pi --mode rpc --session <copied file>`; `get_state` and `get_messages` returned the old history, with `messageCount 10` and the session name preserved.
  7. Sent a new prompt.

  The fake server received the **whole earlier conversation** in `messages`. The interrupted tool call came back as an assistant `tool_use` followed by a **synthesised** `{"type":"tool_result","content":"No result provided","is_error":true}`. That synthesised result is not written to the file. So:
  - A crashed run is **not** continued automatically. The daemon must send a new prompt, for example "The previous run was interrupted; continue."
  - Partially executed side effects (here: the bash command) are unknown to the model.

  Samples: `rpc-session-then-sigkill.annotated.jsonl`, `session-file-crashed-midtool.jsonl`, `rpc-resume-on-new-agent-dir.annotated.jsonl`.
- **What the capsule must contain.**
  - The session `.jsonl`.
  - Any extension state stored as `custom` entries; these live in the same file.
  - The agent dir only if it is not baked into the image. Neither `auth.json` nor `models-store.json` holds anything important.
- **Cursoring.** `get_entries {since: <lastSeenEntryId>}` is a durable cursor across restarts. **verified.** The daemon can use entry ids to deduplicate replays into Nanode's own event log.

## 8. Compaction

- **Automatic compaction.** It triggers when `contextTokens > contextWindow − compaction.reserveTokens`, with a default reserve of 16384. It keeps about `compaction.keepRecentTokens` (default 20000) of recent history and summarises the rest **with the same model**. It can run **between turns in the middle of a run**: in the capture, `turn_end` (tool use) is followed by `compaction_start{reason:"threshold"}`, `compaction_end`, `turn_start`, with no new `agent_start`. **verified** (`rpc-compaction-auto.annotated.jsonl`, using a model with `contextWindow 3000`).
- **Manual compaction.** Use the RPC `compact {customInstructions?}`. It emits `compaction_start{reason:"manual"}` and `compaction_end`, and the response carries the result. A small session gives `success:false, "Nothing to compact (session too small)"`. **verified** (`rpc-compaction-manual.annotated.jsonl`).
- **Storage.** The summary is stored as a `compaction` entry in the session file: `{summary, firstKeptEntryId, tokensBefore, details:{readFiles,modifiedFiles}, usage, fromHook:false, systemMessage}`. The raw history stays in the file. **verified** (`session-file-with-compaction.jsonl`).
- **Next request after compaction.** It starts with a user message: "The conversation history before this point was compacted into the following summary:\n\n<summary>…</summary>". The kept messages follow it. **verified.**
- **Controls.** `set_auto_compaction`, the `compaction.*` settings, and the extension hook `session_before_compact` (cancel it or supply your own summary). **docs.**

## 9. Extensions

Reference: [extensions.md](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/extensions.md). The test extension is `pi-samples/nanode-ext.ts`.

- **Format.** A TypeScript or JavaScript module with `export default function (pi: ExtensionAPI) {…}`, sync or async. It is loaded through jiti, so no build step is needed. Imports of `@earendil-works/pi-coding-agent`, `@earendil-works/pi-ai`, `typebox` and `node:*` resolve to Pi's own copies; no `npm install` was needed. **verified.**
- **Discovery.** Explicit `-e <file|dir>` (repeatable) is **verified**. Auto-discovery from `<agent-dir>/extensions/*.ts` is also **verified**. Discovery of `*/index.ts`, or of a `package.json` with a `pi.extensions` field, is **docs** only. Project `.pi/extensions` load only when the project is trusted. Other routes are the `settings.json` `"extensions"` and `"packages"` lists. **docs.**
- **Registering a tool.**
  - `pi.registerTool({name, label, description, promptSnippet?, promptGuidelines?, parameters: Type.Object(…), executionMode?, async execute(toolCallId, params, signal, onUpdate, ctx){ return {content:[…], details, isError?, terminate?} }})`.
  - The tool showed up in the request `tools` as `nanode_ping`, and the model's call ran. **verified.**
  - **Streaming partial output:** `onUpdate({content:[…], details})` produces `tool_execution_update.partialResult`. In the capture, three updates arrived 150 ms apart. **verified.**
  - Tools must truncate their own output; the built-in limit is 50 KB or 2000 lines. **docs.**
- **Overriding a built-in tool.**
  - Register a tool with the same name (`bash`, `read`, `edit`, `write`, `grep`, `find`, `ls`). It replaces the built-in without warning. **verified:** the request's `bash` description became "NANODE-OVERRIDDEN bash: …" and the override ran.
  - `createBashTool(cwd, {spawnHook, operations})` reuses Pi's implementation. `spawnHook` can rewrite the command, cwd and env. `BashOperations` and the other `*Operations` interfaces let you route execution elsewhere, for example into daemon-owned terminals. **docs.**
  - `--no-builtin-tools` keeps only extension tools. **docs.**
- **Hooking tool calls before they execute.**
  - `pi.on("tool_call", (event, ctx) => …)` runs after `tool_execution_start` and before execution. It can mutate `event.input` or return `{block:true, reason, terminate?}`.
  - Verified with an approval flow: `ctx.ui.confirm` emitted an RPC `extension_ui_request`, the client answered `confirmed:false`, and the tool ended `isError:true` with content "Denied by Nanode user". The model was told and continued. **verified.**
  - The order is `tool_execution_start`, then `tool_call` (gate), then `tool_execution_update`, then `tool_result` (can rewrite the result), then `tool_execution_end`. **docs.**
- **Lifecycle and provider hooks.** All **docs**; the ones marked "verified" were tested.
  - Session: `session_start{reason}` (verified), `session_shutdown`, `project_trust`.
  - Agent: `before_agent_start` (can inject messages and patch the system prompt for this run), `agent_start/end`, `agent_before_settle` (can request a continuation), `agent_settled` (verified).
  - Turn and message: `turn_start/end` (verified), `message_*`.
  - Context: `context`, `context_with_system`.
  - Provider: `before_provider_headers` (mutate headers; verified by adding `x-nanode-session`), `before_provider_request` (replace the payload), `after_provider_response` (status and headers, including 4xx/5xx), `provider_stream_event`.
  - Other: `model_select`, `input`, `user_bash`, `session_before_compact`.
- **Other ExtensionAPI.**
  - `pi.appendEntry(type, data)` persists state that is **not** sent to the LLM; it appears as an RPC `entry_appended`. **verified.**
  - `pi.sendMessage` / `pi.sendUserMessage` inject messages, with `deliverAs: steer|followUp|nextTurn`.
  - `pi.registerCommand` adds slash commands, which run via `prompt "/name"`.
  - `pi.registerProvider` adds providers.
  - `pi.setActiveTools`, `pi.exec`, `ctx.shutdown()`, `ctx.compact()`.
  - All of this is **docs**.
- **Where extensions run.** Inside the Pi process with full permissions, so they also have access to the proxy token. **docs.**

## 10. Skills, system prompt, context files

- **Skills** follow the [Agent Skills spec](https://agentskills.io/specification): a directory with `SKILL.md` and YAML frontmatter (`name`, `description`, optional `disable-model-invocation`, …).
  - They are found in `<agent-dir>/skills/**`, `~/.agents/skills/`, `.pi/skills` and `.agents/skills` (project; trust needed), via `--skill <path>`, or via settings `skills`.
  - Only the name, description and absolute `location` are put into the system prompt, in `<skills><available_skills>`. The model `read`s the file when needed. `/skill:name` in a prompt forces it.
  - **verified:** a skill in `<agent-dir>/skills/nanode-channels/SKILL.md` appeared in the request `system`.
- **System prompt.**
  - `--system-prompt <text|file>` or `<agent-dir>/SYSTEM.md` (or project `.pi/SYSTEM.md`) **replaces** the preamble, tools, rules and docs part.
  - The `addendum`, `project_context`, `skills` and `cwd` sections are still appended. **verified** with `SYSTEM.md`.
  - `<agent-dir>/APPEND_SYSTEM.md` appends as `<addendum>`. **verified.**
  - **`--append-system-prompt` replaces APPEND_SYSTEM.md; it is not added to it.** With the flag present, the APPEND_SYSTEM.md text was absent. **verified.**
- **Context files.** `AGENTS.md`/`CLAUDE.md`/`AGENTS.override.md` are read from the agent dir, the cwd and its parent dirs, whatever the trust setting. They land in `<project_context>`. **verified** for cwd `AGENTS.md`. `-nc` disables them.
- **Session copy.** Prompt sections are also persisted in the session as `role:"system"` entries. When a section changes, Pi appends a patch. **verified.**

## 11. Gotchas for the Rust side

1. **Idle detection.**
   - Wait for `agent_settled`, not `agent_end`.
   - A `prompt` response with `disposition:"handled"` means no run started, so no `agent_settled` will follow.
   - An `abort` response arrives *after* `agent_settled{aborted:true}`.
2. **Turn failures.** A model error surfaces as `stopReason:"error"` on the last assistant message, and the RPC `success` stays true. Map `errorMessage` (format `"<HTTP status> <body>"`) to Nanode errors. A 401 from the proxy (expired thread token) is **not** retried.
3. **JSONL splitting.** Split on LF bytes only (U+2028 can occur inside strings). Never parse stderr. Pi writes warnings there, such as `No project session found with id …`.
4. **Line sizes.** `agent_end`, `get_messages` and `get_entries` lines include the whole run or session, including the system prompt and possibly base64 images. Use a reader with no line-length limit.
5. **Session cwd.** If the stored cwd is missing, startup is fatal. Use a fixed workspace path, or rewrite the header.
6. **Crash recovery.** After a crash, an unfinished tool call is replayed to the model as `"No result provided"` (error). Nothing resumes automatically. Pi Durable is a different, experimental product.
7. **`--append-system-prompt` vs APPEND_SYSTEM.md.** The flag replaces the file. Use exactly one of them.
8. **Requests Pi makes besides turns.** These all hit the proxy: compaction and branch summaries, retries (up to 3 by default), and cache warming (off unless `promptCache` is declared). Set `PI_OFFLINE=1` to stop Pi contacting pi.dev.
9. **Project trust.** RPC never prompts. The default (`ask`) silently ignores a repo's `.pi/` (extensions, settings, MCP), but `AGENTS.md` always loads. Pass `--no-approve` explicitly.
10. **Built-in extensions.** MCP, llama.cpp, codemode and tool-search load by default. Use `--no-extensions -e <ours>` to get a deterministic tool and command surface.
11. **Bash output streaming.** Bash `partialResult` text is cumulative, so do not append it. Batch it in the daemon, as the plan already says for text (about 50 ms).
12. **The RPC `bash` command.** It is for user-typed shell commands. Its output reaches the model only on the next prompt, and only if `excludeFromContext` is false. It goes through extension `user_bash` hooks, not `tool_call`.
13. **What the fake server does not show.** The usage and cost numbers come from the fake server. Real cache accounting (`cacheWrite1h`, etc.) depends on the proxy passing Anthropic's `usage` through unchanged.

## 12. Not verified

- Image prompts.
- `fork` / `clone` / `switch_session` / `new_session` / `set_model` / `export_html`.
- `abort_retry`.
- Context-overflow recovery.
- `forceAdaptiveThinking` / `xhigh` / `max` body shapes.
- `!command` apiKey.
- `PI_CACHE_RETENTION=long`.
- The `--no-extensions` effect on `get_commands`.
- Dialog timeouts.
- SIGTERM shutdown timing during an active run.
- Behaviour against the real Anthropic API. All tests used the fake server, so real SSE edge cases (`error` events mid-stream, `ping`s, `redacted_thinking`) were not exercised.

## Sources

- npm: `npm view @earendil-works/pi-coding-agent` and `npm view @mariozechner/pi-coding-agent` (run 2026-12-03)
- Package docs (1.7.0), mirrored at https://github.com/earendil-works/pi/tree/main/packages/coding-agent/docs:
  - `rpc.md`, `rpc-commands.md`, `json.md`, `rpc-extension-ui.md`
  - `extensions.md`, `models.md`, `models-configuration.md`, `custom-provider.md`
  - `configuration.md`, `settings.md`, `environment-variables.md`, `cli.md`, `security.md`
  - `sessions.md`, `session-format.md`, `compaction.md`, `skills.md`, `containerization.md`
  - `CHANGELOG.md`
- Protocol types: https://github.com/earendil-works/pi/blob/main/packages/coding-agent/src/modes/rpc/rpc-types.ts
- Move to Earendil: https://pi.dev/changelog/2026/5/7/pi-has-a-new-home
- Pi 1.0: https://earendil.com/posts/pi-1-0/
- Pi Durable: https://earendil.com/posts/pi-durable/ and https://github.com/earendil-works/pi/blob/main/packages/durable/README.md
