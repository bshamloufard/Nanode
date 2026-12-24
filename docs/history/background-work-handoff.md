# Background work: handoff for iOS wiring and UI

This page hands the backend for background work to the next phase: wiring it into the iOS app and designing its UI. It says what was built, how a client uses it, how to run it, and what the UI will need. The design and its reasons are in [decision 0026](../decisions/0026-background-work.md). The contracts in [`contracts/`](../contracts/) are the source of truth for every field named here: [events.md](../contracts/events.md), [client-protocol.md](../contracts/client-protocol.md) and, for how the agent side works, [harness-pi.md](../contracts/harness-pi.md). [ios-handoff.md](../ios/client.md) is the brief for the app as a whole; this page adds to it.

Nothing under `ios/` was changed by this work.

## 1. What was built

Four things the agent in a thread can now do. All four are backend only: the daemon in the machine, the Pi extension, the control plane, the protocol types, and the `nanode` command-line client.

**Background task.** The agent starts a plain process (a test run, a build, a dev server) with the tool `task_start` and keeps working. The daemon owns the process and writes its output to a log in the machine. The agent reads the log with `task_output` and stops the task with `task_stop`. When a task ends, the agent is told: with its next tool result, or, if it had nothing else to do, the turn stays open until the task ends and the agent is told then. A task started with `notify: false` (a dev server) never holds a turn. The user can list tasks, read their output and stop them from a client.

**Subagent.** The agent calls `run_subagent` with a title and a prompt. The daemon starts a second, short-lived agent in the same machine, with the same files and the same model. It does the one job and its last message comes back as the tool's result. The main agent's context gets only that message. Several `run_subagent` calls in one message run at the same time (4 at once, 16 per turn, 30 minutes each). A subagent cannot start subagents, tasks or threads.

**Fork.** The same tool with `context: "fork"`. The subagent starts with a copy of everything the main agent has seen so far in the thread, so the prompt does not have to explain the situation again.

**Background session.** The agent calls `start_thread` with a title and a prompt. The control plane creates a new thread for the same user, on the same repository and model, with its own machine. The new thread reports to the user, like any thread: its results appear in it and the user gets its push when its turn ends. The thread that started it hears nothing back. A thread started this way cannot start threads; a thread can start 4 between two user messages.

What changed from the first idea, and why:
- "Notify the agent when a task finishes" does not wake a sleeping agent. A thread only runs for an input from the user or a trigger, so the notice waits for the agent's next step: the next tool result, the end of the run (which is held open for it), or the start of the next run.
- A subagent blocks the tool call that started it. Parallel work is several calls in one message, not a subagent left running in the background. This keeps one rule: a turn is over when the agent and everything it started for that turn are done.
- A background session is an ordinary thread with a parent, not a new kind of thing. Everything a client already does for a thread works for it.

## 2. How a client uses it

### 2.1 Background tasks

The task list of a thread comes three ways. They agree with each other.

1. **`caught_up.tasks`** on the WebSocket, when the client subscribes. An array of `TaskInfo`; absent means empty. At most 8 running and 32 ended tasks.
2. **Events** in the thread's log, live and in history:
   - `task.started`: `task_id`, `title`, `command`, `notify`, `item_id?` (the `task_start` tool call that started it).
   - `task.ended`: `task_id`, `status` (`exited`, `stopped`, `timed_out`, `lost`), `exit_code?`, `stopped_by?` (`agent` or `user`, with `stopped`), `duration_ms`.
   - Both may come with no `turn_id`: a task can start in a turn and end long after it.
3. **`GET /v1/threads/{id}/tasks`**, which answers `{tasks: [TaskInfo]}` from the machine itself.

`TaskInfo` is `{task_id, title, command, state, exit_code?, notify, started_at, ended_at?, output_bytes}`. `state` is `running`, `exited`, `stopped`, `timed_out` or `lost`.

A client keeps the list by starting from `caught_up.tasks` and applying `task.started` and `task.ended` as they arrive. `output_bytes` only changes when the list is fetched again; it is not streamed.

**Output** is never in events. Read it with `GET /v1/threads/{id}/tasks/{task_id}/output?offset=&limit=`:
- The answer is `{task_id, text, offset, next_offset, total_bytes, state, exit_code?}`.
- With no `offset` it returns the last `limit` bytes (default 64 KiB, at most 256 KiB). That is the right first read for a "show output" screen.
- To follow a running task, read again from `next_offset` every second or two while the screen is open and `state` is `running`. There is no push of output.
- Offsets count bytes. `text` is UTF-8 with any broken character replaced. Secrets are replaced with `[redacted:NAME]`, as in events.

**Stop** with `POST /v1/threads/{id}/tasks/{task_id}/stop`. It answers `{task: TaskInfo}` after the stop. Stopping an ended task does nothing and answers the task as it is. A `task.ended` with `stopped_by: "user"` follows in the log. The agent is told at its next step that the user stopped it.

Rules a client must know:
- The three task routes need an `active` thread; otherwise 409 `thread_not_active`. They do not wake a thread and do not count as use of it (same as files and diff). The machine answers within 20 seconds, else 503 `unavailable`.
- An unknown task id is 404 `not_found`.
- Tasks do not keep a machine awake. When the thread sleeps (warm), its tasks are frozen and continue on wake. When the machine is replaced (the thread went cold and was restored), its tasks are gone: they end `lost` and their output is gone with the machine.
- A `task.started` with no `task.ended` whose id is not in the current list is over. A second `task.ended` for a task already seen ended is ignored.
- A turn that is waiting for a task looks like any running turn: `turn.started` with no `turn.completed`, no open item, at least one running task with `notify: true`. The user can still send a message (it is taken into the same run) or abort (the turn ends; the task keeps running and holds no later turn).

### 2.2 Subagents

A subagent is not a new kind of event. It is items in the same turn:

- The `run_subagent` call is a `tool_call` item with `tool: "run_subagent"` and `channel: "agent"`. Its `input` is `{title, prompt, context?}` (`context` is `fresh` or `fork`). Its `title` is the title the agent gave. Its `output.text` is the subagent's final message. `status` is `error` when the subagent failed, and the output says why.
- Each tool call the subagent makes is a normal `tool_call` item of the same turn with **`agent_id`** set to the id of the `run_subagent` item that owns it. It has no `terminal_id`: a subagent's shell is its own, not the shared terminal.
- The subagent's own text and reasoning are not in the log. Only its tool calls and its final message are.
- Several subagents run at once, so items with different `agent_id`s interleave.
- A subagent's items are completed before the `run_subagent` item that owns them.
- The hub keeps live text for 16 open items per thread. With several subagents each running tool calls, live output deltas for items beyond that are dropped; `item.completed` still carries the full output.
- The turn's `usage` includes the subagents' model calls.

A client that does not know `agent_id` shows a subagent's calls as the main agent's own. That is wrong but harmless.

### 2.3 Threads started by an agent

- `Thread.parent_thread_id` is set on a thread another thread started. It is in `GET /v1/threads`, in `thread.created` (`data.parent_thread_id`), and it goes away with a `thread.patch` if the parent is deleted.
- In the parent's log: `thread.spawned` with `thread_id` (the new thread), `title` and `item_id?` (the `start_thread` tool call). This is the place to put a link to the new thread.
- In the new thread's log, the first input is `trigger.received` with `source: "thread"`, `summary: 'Started by "<parent title>"'`, `ref: {parent_thread_id}` and `text` (a fixed opening sentence from Nanode, then a blank line, then the prompt the agent wrote). Its first turn has `trigger: "trigger"`.
- The new thread is announced with a `thread.patch` on the user's socket like any new thread, and its `turn_done` push is the normal one.
- A client can also create a linked thread: `POST /v1/threads` with `parent_thread_id`. The parent must be the user's own (else 404 `thread_not_found`) and must not itself have a parent or have been started by an agent (else 400 `invalid_request`).

### 2.4 What an old client sees

- Unknown event types (`task.started`, `task.ended`, `thread.spawned`) are kept as unknown and not shown. Nothing breaks.
- A `trigger.received` with the unknown source `thread` shows however the app shows an unknown source.
- `channel: "agent"` is an unknown channel value. `agent_id`, `parent_thread_id` and `caught_up.tasks` are unknown fields and are ignored.
- Push kinds are unchanged. No new push was added.

## 3. How to run it

Everything runs on one computer with every vendor faked; the model is a fake that follows a script written in the prompt. `docs/getting-started.md` has the full instructions.

```sh
scripts/setup.sh                 # checks prerequisites, builds, starts the whole stack; leave it running
eval "$(scripts/setup.sh env)"   # in a second terminal: puts `nanode` on PATH and signs in
```

New client commands:

```sh
nanode tasks <thread>                                   # list tasks
nanode task output <thread> <task> [--offset N] [--limit N]
nanode task stop <thread> <task>
nanode new|run … --parent <thread>                      # a linked thread
nanode threads                                          # shows "(from <parent id>)"
```

`nanode watch` and `nanode run` print task events, `thread.spawned`, and a subagent's tool calls with a `[subagent]` prefix. Add `--json` to any command to see the exact messages a client receives.

Three things to try by hand. Each was run on the local stack as written. The fake model answers model call *k* with step *k* of the script in the prompt; a subagent's or a new thread's own script travels inside the tool call's `prompt`.

**A task the agent waits for.** The turn stays open for 5 seconds after the agent has nothing left to say, then the agent is told and finishes.

```sh
nanode run --repo acme/web --title task-demo 'Run the tests in the background and tell me the result.

[[nanode-fake-script
1:
tool: task_start {"command": "for i in 1 2 3 4 5; do echo test $i ok; sleep 1; done; echo 5 passed; exit 0", "title": "Test suite"}
2:
say: The tests are running; I will wait for them.
3:
say: The tests finished: 5 passed.
]]'
```

What the client prints (shortened):

```text
[6] turn started
[8] task t-zvxh3r started: Test suite (the agent is told when it ends)
agent: The tests are running; I will wait for them.
[12] task t-zvxh3r exited (exit 0) after 5.0 s
agent: The tests finished: 5 passed.
[15] turn completed; … 3 model calls
```

**A dev server the user lists, reads and stops.**

```sh
nanode run --repo acme/web --title server-demo 'Start a dev server.

[[nanode-fake-script
1:
tool: task_start {"command": "i=0; while true; do i=$((i+1)); echo \"GET /page/$i 200\"; sleep 1; done", "title": "Dev server", "notify": false}
2:
say: The server is running.
]]'
T=$(nanode threads | grep -w server-demo | grep -oE '[0-9a-f-]{36}' | head -1)
nanode tasks $T
ID=$(nanode tasks $T --json | grep -oE 't-[a-z0-9]{6}' | head -1)
nanode task output $T $ID --limit 60
nanode task output $T $ID --offset 0 --limit 40 --json
nanode task stop $T $ID
nanode events $T | tail -2
```

The JSON read answers `{"next_offset":40,"offset":0,"state":"running","task_id":"t-6h3gar","text":"GET /page/1 200\nGET /page/2 200\nGET /pag","total_bytes":64}`, and the log ends with `task t-6h3gar stopped by the user after 3.2 s`.

**Two subagents at once (one fresh, one fork), then a started thread.** The fork knows the build id only because it has the main agent's context; the value is computed by the first command, so it is nowhere in the prompts.

```sh
nanode run --repo acme/web --title agents-demo 'Look into two things at once, then start a side thread.

[[nanode-fake-script
1:
bash: echo "the build id is $((40+2))-blue"
2:
tool: run_subagent {"title": "Count the files", "prompt": "Count the files.\n\n[[nanode-fake-script\n1:\nbash: ls | wc -l\n2:\nsay: There is 1 file at the top level.\n]]"}
tool: run_subagent {"title": "Recall the build id", "context": "fork", "prompt": "What is the build id?\n\n[[nanode-fake-script\n1:\nrecall: 42-blue\n]]"}
3:
tool: start_thread {"title": "Write the changelog", "prompt": "Write a changelog.\n\n[[nanode-fake-script\n1:\nbash: echo changelog > CHANGELOG.md && ls\n2:\nsay: The changelog is written.\n]]"}
4:
say: Both answers are in and the side thread is started.
]]'
nanode threads
```

`nanode threads` then shows `Write the changelog acme/web (from <agents-demo's id>)`, and `nanode events <new thread>` starts with `Started by "agents-demo" (thread …)` and ends with its own completed turn.

To send a message while a turn waits for a task, start a `task_start` with `sleep 12` in one terminal and `nanode send <thread> '…'` from another: the log shows `message … taken into the turn`, the agent answers, and the turn still ends only after the task does.

Tests:

```sh
scripts/dev-db.sh start
export NANODE_TEST_DATABASE_URL=$(scripts/dev-db.sh url)
cargo test --workspace --no-fail-fast
cargo test -p nanode-e2e --test background                 # the 15 end-to-end scenarios for this work
```

`crates/nanode-e2e/tests/background.rs` is the best executable description of the behaviour: each test drives the real control plane, daemon, Pi and `nanode` client with a scripted model. The JSON samples a client should decode are in `crates/nanode-proto/fixtures/` (the new ones are named `task.*`, `thread.spawned*`, `trigger.received__thread`, `thread.created__with_parent`, `item.completed__tool_call_agent`, `item.completed__tool_call_subagent_child`, `caught_up__tasks`, `tasks.*`, `thread__spawned`, `threads.create.request__parent`).

## 4. iOS wiring: what to do first

1. **Protocol types.** Add to NanodeKit: the three event types, `TaskInfo` and its state, `caught_up.tasks`, `ToolCall.agent_id`, channel `agent`, trigger source `thread`, `Thread.parent_thread_id`, `CreateThread.parent_thread_id`, and the three task routes. `ios/NanodeKit/Tests/NanodeProtoTests/FixtureTests.swift` reads the shared fixtures and is expected to fail on the new files until the types exist (not run here: there is no Xcode in the build environment). CI does not run the iOS tests, so nothing is red today.
2. **Task state in the sync layer.** Seed from `caught_up.tasks` and apply `task.*` events. While the thread is not active the list can still be shown, but the three routes refuse, so output and stop are unavailable until it wakes.
3. **Timeline.** Group items by `agent_id` under their `run_subagent` item. Decide what `task.started`, `task.ended` and `thread.spawned` look like as rows.
4. **Thread list.** Show the link from a child thread to its parent, and handle the link disappearing.

## 5. UI needs noticed while building

- **A turn that is waiting on a task.** The agent is not thinking and not running a tool, but the turn is open. The app needs a state for it ("Waiting for Test suite…"), with the task's output one tap away and the abort button still meaning "stop waiting". Derive it: open turn, no open item, a running task with `notify: true`.
- **A place for running tasks outside the timeline.** A dev server runs across many turns. `task.started` scrolls away; the list (`caught_up.tasks`) is what stays true. A small "running" strip or sheet per thread fits.
- **Task output viewer.** Tail first, then poll from `next_offset` while open. Output can be up to 16 MiB; read it in pages. It is the process's raw output, so it may contain terminal escape codes.
- **Stop.** One button, safe to press twice. After it, the row should say the user stopped it (`stopped_by`).
- **Lost and timed out** are different from failed. `lost` means the machine went away, not that the command failed.
- **Subagents.** One collapsed row per `run_subagent` item: title, running or done, a count of its tool calls, the final message when done. Expanding shows its calls. Up to 4 run at once and their calls interleave, so grouping by `agent_id` is needed for the timeline to be readable. `input.context == "fork"` could be shown as a small label; it changes nothing else for the client.
- **Started threads.** In the parent: a row for `thread.spawned` that opens the new thread. In the child: a header line from the trigger's `summary` and a way back to the parent. The trigger's `text` begins with a sentence Nanode wrote for the agent; the app may prefer to show only the part after the first blank line.
- **Thread list.** Children could be shown under their parent or flat with a small "from …" mark. A child keeps running and notifying when the parent is asleep or deleted.
- **Usage.** A turn with subagents costs more model calls than its visible messages suggest. If the app shows per-turn usage, it already includes them.

## 6. Open questions

These were left open on purpose. None blocks the wiring.

1. Should task output stream live over the socket instead of being polled? Polling was chosen because it needs no new channel and output is only wanted while someone looks.
2. Should the user be able to answer a subagent, or see its text as it writes? Today only its tool calls and final message are visible.
3. Should a subagent be limited to reading (no edits)? Today a fresh subagent can edit files; the main agent is told to give it one focused job.
4. Should a started thread be able to report back to its parent, or start from the parent's uncommitted files? Today it starts from the repository's base branch and reports only to the user.
5. Should a finished task be able to wake an idle agent (start a turn by itself)? Today it cannot: only the user and triggers start turns.
6. Should the app let the user start a linked thread (`parent_thread_id`) by hand, or is the link only for agent-started threads?
7. Should there be a push when a long task ends or when an agent starts a thread? None was added; the child thread's own `turn_done` push is the only signal.

## 7. Known gaps

- **Only the fake model has driven this.** Every test and the hands-on run used the scripted fake model with the real Pi, daemon, control plane and client. No real model has yet chosen these tools by itself, so the tool descriptions and the guidance text given to the agent (`crates/nanode-daemon/src/piconfig.rs`, `extensions/nanode/index.ts`) are untested for how well a model follows them.
- **Only the local sandbox provider has run this.** A warm pause there freezes processes. A hosted provider is expected to do the same, but that was not checked.
- **Deploy order matters.** The control plane must be deployed before any daemon that writes the new event types: a control plane that does not know `task.started` closes the daemon's socket. The migration `supabase/migrations/20261213000000_thread_parent.sql` must be applied, and the sandbox image rebuilt for the new daemon and extension.
- **The socket check is off on the local stack.** In production the daemon refuses a subagent's process that calls the main agent's socket methods directly. On the local stack the agent runs as the same user as the daemon, the callers cannot be told apart, and only the extension's own refusals and the one-claim rule apply. The check is tested with a separate user in the daemon's integration tests.
- **A task can end twice in the log** in one rare case (a machine that dies without saving). Readers ignore the second `task.ended`; the control plane and the command-line client already do.
- **A task's end at daemon shutdown is best effort.** If the machine is stopped while a task runs, its `task.ended` may not reach the log; the task is then reported `lost` after the restore.
- **Subagents use the main agent's model and effort.** There is no setting for a cheaper or stronger model per subagent.
- **Tests that failed once under heavy load and passed on rerun**, all existing before this work or unrelated to it: `close_4410_makes_the_daemon_exit` (daemon), `client::subscribing_during_appends_misses_nothing` and `queue::random_interleavings_keep_the_cap_and_leave_no_slot_idle` (control plane), and two terminal and task unit tests in the daemon when several test suites ran at the same time.
- **iOS protocol tests are expected to fail** until the new types are added (section 4, step 1).
