# Background work in the app

Background tasks, subagents, forks and threads an agent starts, in the
app. The backend is decision
[0026](../decisions/0026-background-work.md); what a client is told is
the second half of this page, [What the backend gives a
client](#what-the-backend-gives-a-client), and the contracts. The design, the options it weighed and the research behind it
are in Notion, "Nanode iOS: background work, design". This page is what
is built: every state and every string. If the two disagree, fix the
design first, then this.

Read `docs/ios/colour.md` and `docs/decisions/0022-ios-app-architecture.md`
before changing a screen, and
[0034](../decisions/0034-ios-thread-as-a-story.md) for how a thread reads.
On screen a subagent is a "helper".

## Principles the build holds to

1. **Status comes from pending work.** One pure function decides what
   the thread is doing, from open items, running subagents, running
   tasks the agent is told about and pending approvals. Nothing reads
   "is a turn open" by itself.
2. **Liveness is evidence.** What moves is a fact arriving: a clock, the
   last line a process printed, a mark per tool call, bytes written.
   There is no spinner on any row.
3. **One object, one place.** A task: the dock and the Tasks sheet. A
   subagent: its row in the timeline and its sheet. A started thread: a
   thread. The timeline keeps the moment and links to the place.
4. **Calm at rest.** With nothing running, none of this is on screen. A
   task is grey: a process is not the agent's turn.

## The package (`ios/NanodeKit`)

Protocol types for `task.started`, `task.ended`, `thread.spawned`,
`TaskInfo`, `caught_up.tasks`, `ToolCall.agent_id`, channel `agent`,
trigger source `thread`, `parent_thread_id` on a thread, on
`thread.created` and on a create request, and the three task routes.
The thread's task list is kept in the sync layer: seeded from
`caught_up.tasks`, then `task.*` events applied, with the rules
of section 2.1 below. Task output is never stored, like terminal bytes.

## View state (`ios/App/ViewState`)

Plain values, as everywhere: `Tasks/TaskState.swift`, `Thread/AgentsState.swift`
and `Thread/StartedThreadState.swift`.

- `TaskRowState`: one task. `status` is `running`, `finished`,
  `failed(exitCode)`, `stopped(by)`, `timedOut` or `lost`. While it
  runs: `activity` (the last five samples of bytes written, each 0...1),
  `lastLine`, `quietSince`.
- `TasksState`: `running`, `ended`, and `reach`: `live`, `asleep` (the
  routes refuse; tasks are frozen with the machine) or `offline`.
- `AgentsState` / `AgentState`: one fan-out (the subagents one message of
  the agent started) and its subagents: title, `forked`, `status` (a
  `StepStatus`), `prompt`, `steps` (its tool calls, `StepState`s),
  `result`, `startedAt`, `durationText`.
- `TaskMomentState`: a task ended (or started with no step to carry it).
- `StartedThreadState`: the child's id and title, its row as the
  thread list has it now (nil once it left the list), and `archived`.
- `ThreadOriginState`: the parent's id, title and status mark.
- `ThreadStatusState`: what the thread is doing. `mark`, the `helpers`
  that ride on it, `text`, `since`, `line` (a second, quieter line),
  `taskID` (the task the words name) and `doing` (the thought or call the
  turn is in, or that the agent is writing).
- `ThreadRowState` gains `origin` (the parent's title).
- `StepState` gains `taskID` (the `task_start` step: "Open its output").

## Mapping rules (`ThreadMapper`, pure, tested)

**Work and helpers.** What the agent thinks and does between two things
it says is one run, in order. A `run_subagent` call (channel `agent`) and
every call whose `agent_id` names it go to an `AgentsState`; consecutive
`run_subagent` calls share one, and a run and a fan-out close each other.
Every other call is the agent's own work (`WorkState`). A call with an
`agent_id` whose owner is not loaded (an older page) is shown nowhere: it
is never the main agent's own.

**What the thread is doing** (first that holds). The header says the
words; the timeline's live row says them too, unless `doing` names
something closer:

| Condition | Words | Mark |
|---|---|---|
| A pending approval | "Needs your decision" | ask |
| A turn is open, no item is open, a running task has `notify`, and the turn's newest entry is an agent message that completed at least a second ago | "Waiting for ‹title›" (28 characters at most), or "Waiting for 2 tasks"; `line` is the task's last line, else "No output yet", else "Quiet for 3m" once it has printed nothing for a minute | wait |
| A turn or an item is open otherwise | "Working", or "Running a helper", "Running 2 helpers" | think, write or work, as the latest open item says |
| Anything else | What the machine is at, or how the last turn ended | [0027](../decisions/0027-ios-status-mark.md) |

The clock is the turn's. The composer's Stop ends the turn, also one that
only waits; the task keeps running.

The last condition of waiting is there because the protocol has
no event for "the run is held open for a task": between two steps a turn
also has no open item. After a tool result, an input or a task ending,
the model runs again, so that gap is "Working"; only after the agent's
own last words is the turn held for the task. The second's grace keeps
words that are followed at once by a tool call from flipping the status.

**Tasks in the timeline.** A `task_start` step carries `taskID` and is
told as "Started ‹title›" from the call's own input, or with the command
where it has no title, so it reads the same when the task list is not
known. A `task.started` with no `item_id` is a line of its own, "Started
‹title›". A `task.ended` is a `TaskMomentState`, which goes after the run
it falls in and does not cut it in two:

| Status | Line | Mark |
|---|---|---|
| exited, code 0 | "‹title› finished · 5.0s" | grey check |
| exited, other | "‹title› failed · exit 1 · 3m 43s" | failed cross |
| stopped, user | "You stopped ‹title› · 3.2s" | grey stop |
| stopped, agent | "The agent stopped ‹title› · 20m" | grey stop |
| timed_out | "‹title› ran out of time · 1h" | failed cross |
| lost | "‹title› was lost with its machine" | grey dash |

A title is cut at 60 characters in a line. A second `task.ended` for one
task adds no line.

**The task list.** `running` is every running task, oldest first, while
the thread is active or paused. A thread whose machine has shut down
(`cold`) has none: they went with the machine and the next wake reports
each `lost`. `reach` is `asleep` for any thread that is not active. The
list is seeded from `caught_up.tasks`, which is empty for a thread that
is not active, so it is read again once when the open thread becomes
active (`TaskWatcher`), and then sampled while a task runs.

**Threads.** `thread.spawned` is a `StartedThreadState`; its row comes
from the thread list by id. The `start_thread` call its `item_id` names
has no step: the card stands in for it. A call that failed spawned
nothing and keeps its step. A `trigger.received` with source `thread`
says "Thread" over the summary as sent, and shows as prompt only the text
after the first blank line. A thread with `parent_thread_id` whose
parent is in the list has a `ThreadOriginState`, and its list row has
`origin`. Neither when the parent is gone.

## Screens

**The dock** (`TaskDock`): a row of chips above the composer, one per
running task, newest last, scrolling sideways past the screen's width.
A chip is the activity trace and the title (at most 22 characters). Tap:
the Tasks sheet at that task's output. A task that ends keeps its chip
for four seconds with its outcome mark in place of the trace, then the
chip leaves. Asleep: a pause mark stands in place of the trace, and the
chip is read out as paused. While the composer is open the dock is not
shown: the keyboard has the bottom of the screen.

**Waiting**: the live row, as the table above, with `line` under the
words. Tap it, or the words in the header: the awaited task's output.

**The Tasks sheet** (system sheet, pages): "Tasks" lists Running then
Ended; a row is the mark, the title, a status line and the command in
mono; a running row has Stop. Reached from the machine button's menu
(Screen, Files, Changes, Tasks, Power and cost), a chip, the waiting
words, a step's "Open its output" and a task's line in the timeline.
Empty: "No tasks", "A process the agent leaves running, like a dev server
or a test run, shows here." Asleep: a note that the tasks are frozen with
the machine.

**The output page**: the command, then the log, and at the bottom a
floating bar: the task's mark, its state and clock, and "Stop task" while
it runs. Monospaced, long lines wrapped;
the sixteen terminal colours, bold and dim are kept and every other
escape is dropped; `\r` returns to the start of the line. It opens at
the last 64 KiB and follows; scrolling up stops following and a
floating "Latest" chip returns to it. While there is earlier output and
the reader is not following, a floating chip at the top, "↑ 15 KB
earlier", reads 64 KiB back. At most 512 KiB is held; following drops
the oldest lines past that. Colour 0 is drawn as the default text
colour. Read every 1.5 s while the task runs and the
page is open, then once more after it ends. States: loading, "No output
yet", "It printed nothing", asleep, lost ("The machine was replaced and
this task's output went with it"), not found, unavailable (retry),
offline. "Stop task" while it runs: one tap, "Stopping…", safe to
repeat.

**Helpers in the timeline** (`AgentsRow`): while any of a fan-out works,
each is a row, in call order: the mark of how it stands; the title (two
lines at most); on the right the clock while it runs, then how long it
took, "Failed" or "Interrupted". Under the title, while it runs, what it
is doing in a step's words ("Starting" before the first call), changing
every half second at most, and under that the trail: a tick per call,
grey done, the agent's colour running, failed red; past 32, the last 32
and "+N". Once it has ended, the first two lines of its result as plain
words, or of the error. Tap a row: its sheet. When all of them have ended
they are one line, "3 helpers finished, 1 failed" (one alone: its title
and how long it took), which unfolds to the rows again.

**The helper's sheet** (`AgentSheet`): the status, the title, "Started
with everything this thread knew at that point." or "Started fresh, with
only the task below."; "Task" (the prompt, folded); its steps down the
same line the thread tells its own with, each opening its page; "Result"
as Markdown, or "Why it failed". It ends by saying what is not kept: "A
helper's steps and its last message are kept. What it said to itself
along the way is not."

**The started-thread card**: the child as a thread row (mark, title,
status line), its status line beginning with "New thread". Tap: opens it.
Gone from the list: one line, "Started the thread “‹title›”, deleted
since" or "archived since", not a button.

**The origin chip**: under the header of a child thread: an arrow
turning up and back (`arrow.turn.left.up`), the parent's status mark, its
title. Tap: opens the parent.

**The thread list**: a child's row looks like any other, and is read out
with "Started by ‹parent title›".

**Following the end** (`FollowingScroll`, `ScrollEnd`): the timeline, the
log and a step's page share it.

- *The end is a view.* The content ends in a `ScrollEnd`, and the page
  goes to that view, never to an offset worked out from the content's
  height, which a lazy stack only guesses.
- *It opens there,* and is not seen before it stands there.
- *It moves when its end has passed the floor*, and not before: the log
  by what does not fit, the timeline a third of a page further
  (`Stride`). It never goes back by itself.
- *The reader leaves* with a finger, or with a scroll the system animates
  for them (the status bar's tap). Following resumes when they reach the
  end again or ask for it.
- *What the reader opens is not news.* Unfolding something stops the
  following, and what it adds moves nothing above it.
- *Rows that load above wait* until the page is at rest, and land
  together, with the lowest thing in view put back where it was. SwiftUI
  keeps the place of a lazy stack by itself only for fifteen rows or so.
- *A bar that grows over the page takes it along at once*; one that
  shrinks leaves it where it is.

Where things are is asked for once a frame is done and not taken from
what SwiftUI reports: [`ios/motion.md`](motion.md) says why.

**Text size**: the window and every sheet apply `appTextSizes()` (up to
xxxLarge); a system sheet does not inherit the window's limit.

## Motion and touch

One meaning each; still under Reduce Motion, where the words carry it.

| What happened | What moves |
|---|---|
| A task started | Its chip pops into the dock |
| A task is writing | The trace steps left; the new bar grows |
| A task ended | The trace gives way to the outcome mark; four seconds later the chip leaves; a line rises in the timeline; a success or failure haptic if its output is on screen |
| The turn starts waiting | The thread's mark turns into the waiting one; the last line rolls as it changes |
| A subagent made a call | A tick joins its trail; its line rolls |
| A subagent finished | Its mark resolves; the result fades in; with the last one they all fold into one line |
| The user stops a task | A light impact |

## How we know it works

- `swift test` in `ios/NanodeKit` passes, the new fixtures included.
- The mapper's rules above each have a test in `NanodeAppTests`, and so
  does the log reader (escapes, `\r`, partial lines, the cap).
- Demo scenes show the states with no backend (`-demoScene`): `tasks`,
  `waiting`, `task-output`, `tasks-list`, `task-failed`, `tasks-asleep`,
  `agents`, `agents-done`, `agent-sheet`, `started`, `child`.
- The three scripts of section 3 below run from the app against the local stack.

## Must not break

- A turn with no background work looks exactly as it did.
- No colour, opacity, shadow or gradient is written outside the design
  system; no hue on words; a mark never stands without words or a label.
- Task output is never written to the store or a log.
- The task routes are never called for a thread that is not active, and
  never wake one.

## References

Web notes and Mobbin notes from the research are kept with the phase's
report (`docs/history/reports/ios-phase-e.md`).

## What the backend gives a client

This half came from the backend's handoff, and comments in the app cite
it as "the handoff, section 2.1". The contracts are the source of truth
for every field:
[events.md](../contracts/events.md),
[client-protocol.md](../contracts/client-protocol.md) and, for the
agent's side, [harness-pi.md](../contracts/harness-pi.md).

### 1. What the agent can do

Four things.

**Background task.** The agent starts a plain process (a test run, a build, a dev server) with the tool `task_start` and keeps working. The daemon owns the process and writes its output to a log in the machine. The agent reads the log with `task_output` and stops the task with `task_stop`. When a task ends, the agent is told: with its next tool result, or, if it had nothing else to do, the turn stays open until the task ends and the agent is told then. A task started with `notify: false` (a dev server) never holds a turn. The user can list tasks, read their output and stop them from a client.

**Subagent.** The agent calls `run_subagent` with a title and a prompt. The daemon starts a second, short-lived agent in the same machine, with the same files and the same model. It does the one job and its last message comes back as the tool's result. The main agent's context gets only that message. Several `run_subagent` calls in one message run at the same time (4 at once, 16 per turn, 30 minutes each). A subagent cannot start subagents, tasks or threads.

**Fork.** The same tool with `context: "fork"`. The subagent starts with a copy of everything the main agent has seen so far in the thread, so the prompt does not have to explain the situation again.

**Background session.** The agent calls `start_thread` with a title and a prompt. The control plane creates a new thread for the same user, on the same repository and model, with its own machine. The new thread reports to the user, like any thread: its results appear in it and the user gets its push when its turn ends. The thread that started it hears nothing back. A thread started this way cannot start threads; a thread can start 4 between two user messages.

Three rules, and why:
- A task that finishes does not wake a sleeping agent. A thread only runs for an input from the user or a trigger, so the notice waits for the agent's next step: the next tool result, the end of the run (which is held open for it), or the start of the next run.
- A subagent blocks the tool call that started it. Parallel work is several calls in one message, not a subagent left running in the background. This keeps one rule: a turn is over when the agent and everything it started for that turn are done.
- A background session is an ordinary thread with a parent, not a new kind of thing. Everything a client already does for a thread works for it.

### 2. How a client uses it

#### 2.1 Background tasks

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

#### 2.2 Subagents

A subagent is not a new kind of event. It is items in the same turn:

- The `run_subagent` call is a `tool_call` item with `tool: "run_subagent"` and `channel: "agent"`. Its `input` is `{title, prompt, context?}` (`context` is `fresh` or `fork`). Its `title` is the title the agent gave. Its `output.text` is the subagent's final message. `status` is `error` when the subagent failed, and the output says why.
- Each tool call the subagent makes is a normal `tool_call` item of the same turn with **`agent_id`** set to the id of the `run_subagent` item that owns it. It has no `terminal_id`: a subagent's shell is its own, not the shared terminal.
- The subagent's own text and reasoning are not in the log. Only its tool calls and its final message are.
- Several subagents run at once, so items with different `agent_id`s interleave.
- A subagent's items are completed before the `run_subagent` item that owns them.
- The hub keeps live text for 16 open items per thread. With several subagents each running tool calls, live output deltas for items beyond that are dropped; `item.completed` still carries the full output.
- The turn's `usage` includes the subagents' model calls.

A client that does not know `agent_id` shows a subagent's calls as the main agent's own. That is wrong but harmless.

#### 2.3 Threads started by an agent

- `Thread.parent_thread_id` is set on a thread another thread started. It is in `GET /v1/threads`, in `thread.created` (`data.parent_thread_id`), and it goes away with a `thread.patch` if the parent is deleted.
- In the parent's log: `thread.spawned` with `thread_id` (the new thread), `title` and `item_id?` (the `start_thread` tool call). This is the place to put a link to the new thread.
- In the new thread's log, the first input is `trigger.received` with `source: "thread"`, `summary: 'Started by "<parent title>"'`, `ref: {parent_thread_id}` and `text` (a fixed opening sentence from Nanode, then a blank line, then the prompt the agent wrote). Its first turn has `trigger: "trigger"`.
- The new thread is announced with a `thread.patch` on the user's socket like any new thread, and its `turn_done` push is the normal one.
- A client can also create a linked thread: `POST /v1/threads` with `parent_thread_id`. The parent must be the user's own (else 404 `thread_not_found`) and must not itself have a parent or have been started by an agent (else 400 `invalid_request`).

#### 2.4 What an old client sees

- Unknown event types (`task.started`, `task.ended`, `thread.spawned`) are kept as unknown and not shown. Nothing breaks.
- A `trigger.received` with the unknown source `thread` shows however the app shows an unknown source.
- `channel: "agent"` is an unknown channel value. `agent_id`, `parent_thread_id` and `caught_up.tasks` are unknown fields and are ignored.
- Push kinds are unchanged. No new push was added.

### 3. How to run it

Everything runs on one computer with every vendor faked; the model is a fake that follows a script written in the prompt. [getting-started.md](../getting-started.md) has the full instructions.

```sh
scripts/setup.sh                 # checks prerequisites, builds, starts the whole stack; leave it running
eval "$(scripts/setup.sh env)"   # in a second terminal: puts `nanode` on PATH and signs in
```

Client commands:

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

### Open questions

These were left open on purpose. None blocks the wiring.

1. Should task output stream live over the socket instead of being polled? Polling was chosen because it needs no new channel and output is only wanted while someone looks.
2. Should the user be able to answer a subagent, or see its text as it writes? Today only its tool calls and final message are visible.
3. Should a subagent be limited to reading (no edits)? Today a fresh subagent can edit files; the main agent is told to give it one focused job.
4. Should a started thread be able to report back to its parent, or start from the parent's uncommitted files? Today it starts from the repository's base branch and reports only to the user.
5. Should a finished task be able to wake an idle agent (start a turn by itself)? Today it cannot: only the user and triggers start turns.
6. Should the app let the user start a linked thread (`parent_thread_id`) by hand, or is the link only for agent-started threads?
7. Should there be a push when a long task ends or when an agent starts a thread? None was added; the child thread's own `turn_done` push is the only signal.
