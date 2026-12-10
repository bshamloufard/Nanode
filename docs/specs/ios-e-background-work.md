# Spec: phase E of the iOS app, background work

Background tasks, subagents, forks and threads an agent starts, in the
app. The backend is decision
[0026](../decisions/0026-background-work.md); what a client is told is
[background-work-handoff.md](../background-work-handoff.md) and the
contracts. The design, the options it weighed and the research behind it
are in Notion, "Nanode iOS: background work, design". This page is what
is built: every state and every string. If the two disagree, fix the
design first, then this.

Read `docs/ios-colour.md` and `docs/decisions/0022-ios-app-architecture.md`
before changing a screen.

## Principles the build holds to

1. **Status comes from pending work.** One pure function decides what
   the thread is doing, from open items, running subagents, running
   tasks the agent is told about and pending approvals. Nothing reads
   "is a turn open" by itself.
2. **Liveness is evidence.** What moves is a fact arriving: a clock, the
   last line a process printed, a mark per tool call, bytes written.
   There is no spinner on any row.
3. **One object, one place.** A task: the dock and the Tasks sheet. A
   subagent: its row in the Agents card and its sheet. A started thread:
   a thread. The timeline keeps the moment and links to the place.
4. **Calm at rest.** With nothing running, none of this is on screen. A
   task is grey: a process is not the agent's turn.

## The package (`ios/NanodeKit`)

Protocol types for `task.started`, `task.ended`, `thread.spawned`,
`TaskInfo`, `caught_up.tasks`, `ToolCall.agent_id`, channel `agent`,
trigger source `thread`, `parent_thread_id` on a thread, on
`thread.created` and on a create request, and the three task routes.
The thread's task list is kept in the sync layer: seeded from
`caught_up.tasks`, then `task.*` events applied, with the handoff's
rules (section 2.1). Task output is never stored, like terminal bytes.

## View state (`ios/App/ViewState`)

Plain values, as everywhere. `BackgroundState.swift` holds the new ones.

- `TaskRowState`: one task. `status` is `running`, `finished`,
  `failed(exitCode)`, `stopped(by)`, `timedOut` or `lost`. While it
  runs: `activity` (the last five samples of bytes written, each 0...1),
  `lastLine`, `quietSince`.
- `TasksState`: `running`, `ended`, and `reach`: `live`, `asleep` (the
  routes refuse; tasks are frozen with the machine) or `offline`.
- `AgentsState` / `AgentState`: one fan-out and its subagents: title,
  `forked`, `status` (a `StepStatus`), `prompt`, `steps` (its tool
  calls, `StepState`s), `result`, `startedAt`, `durationText`.
- `TaskMomentState`: a task ended (or started with no step to carry it).
- `StartedThreadState`: the child's id and title, and its row as the
  thread list has it now (nil once it is gone).
- `ThreadOriginState`: the parent's id, title, tone and pulse.
- `StatusPillState` gains `mark` (`dot`, `orbit`), `line` (a second,
  quieter line) and the action `stopWaiting`.
- `ThreadRowState` gains `origin` (the parent's title).
- `StepState` gains `taskID` (the `task_start` step: "Open output").

## Mapping rules (`ThreadMapper`, pure, tested)

**Steps and agents.** A run of tool calls is split in order. A
`run_subagent` call (channel `agent`) and every call whose `agent_id`
names it go to an `AgentsState`; consecutive `run_subagent` calls share
one. Every other call goes to `StepsState` as today. A call with an
`agent_id` whose owner is not loaded (an older page) is dropped from
the main steps and shown nowhere: it is never the main agent's own.

**What the thread is doing** (first that holds):

| Condition | Pill |
|---|---|
| A pending approval | "Needs your decision", ringing, Review (unchanged) |
| An item is open | "Working", pulse, Stop (unchanged) |
| A turn is open, no item is open, and a running task has `notify` | "Waiting for ‹title›" (or "Waiting for 2 tasks"), orbit, Stop waiting; `line` is the task's last line, else "No output yet", else "Quiet for 3m" once it has printed nothing for a minute |
| A turn is open otherwise | "Working" (the model is being called) |
| Anything else | As today |

The pill's clock stays the turn's. "Stop waiting" aborts the turn; the
task keeps running.

**Tasks in the timeline.** A `task_start` step carries `taskID`. A
`task.started` with no `item_id` is a quiet line, "Started ‹title›". A
`task.ended` is a `TaskMomentState`:

| Status | Line | Mark |
|---|---|---|
| exited, code 0 | "‹title› finished · 5.0s" | grey check |
| exited, other | "‹title› failed · exit 1 · 3m 43s" | failed |
| stopped, user | "You stopped ‹title› · 3.2s" | grey stop |
| stopped, agent | "The agent stopped ‹title› · 20m" | grey stop |
| timed_out | "‹title› ran out of time · 1h" | failed |
| lost | "‹title› was lost with its machine" | grey |

A title is cut at 60 characters in a line. A second `task.ended` for one
task adds no line.

**Threads.** `thread.spawned` is a `StartedThreadState`; its row comes
from the thread list by id. A `trigger.received` with source `thread`
shows the tag `THREAD`, the summary as sent, and as prompt only the text
after the first blank line. A thread with `parent_thread_id` whose
parent is in the list has a `ThreadOriginState`, and its list row has
`origin`. Neither when the parent is gone.

## Screens

**The dock** (`TaskDock`): a row of chips above the status pill, one per
running task, newest last, scrolling sideways past the screen's width.
A chip is the activity trace and the title (at most 22 characters). Tap:
the Tasks sheet at that task's output. A task that ends keeps its chip
for four seconds with its outcome mark in place of the trace, then the
chip leaves. Asleep: the trace is flat and the chips read "Paused".

**The waiting pill**: as the table above. Tap the words: the awaited
task's output.

**The Tasks sheet** (system sheet, pages): "Tasks" lists Running then
Ended; a row is the mark, the title, a status line and the command in
mono; a running row has Stop. Reached from the workspace menu (Files,
Changes, Tasks), a chip, the pill, a step's "Open output" and a task
line in the timeline. Empty: "No tasks", "A process the agent leaves
running, like a dev server or a test run, shows here." Asleep: a note
that the tasks are frozen with the machine.

**The output page**: the status, the command, then the log. Monospaced;
the sixteen terminal colours, bold and dim are kept and every other
escape is dropped; `\r` returns to the start of the line. It opens at
the last 64 KiB and follows; scrolling up stops following and "Latest"
returns to it. "Load earlier" reads 64 KiB back; a note says "Showing
the last 128 KB of 3.1 MB". At most 512 KiB is held; following drops the
oldest lines past that. Read every 1.5 s while the task runs and the
page is open, then once more after it ends. States: loading, "No output
yet", "It printed nothing", asleep, lost ("The machine was replaced and
this task's output went with it"), not found, unavailable (retry),
offline. "Stop task" while it runs: one tap, "Stopping…", safe to
repeat.

**The Agents card** (`AgentsCard`): header "Agents" and, on the right,
"2 of 3 working", then "3 agents · 41s". One row per subagent in call
order: the step mark; the title (two lines at most) with a `FORK` tag;
the clock while it runs, the duration after. Under the title, the
latest call's title in mono while it runs ("Starting…" before the
first), then the first two lines of the result, or of the error. Under
that the trail: a mark per call, grey done, the agent's colour running,
failed red; past 32, the last 32 and "+N". Tap a row: its sheet.

**The agent sheet**: the status, the title, "Started from this thread's
context" or "Started fresh" and the count of steps; "Task" (the prompt,
collapsed); the Steps card of its calls; "Result" as Markdown.

**The started-thread card**: header "Started a thread", "Runs by
itself"; under it the child as a thread row (dot, title, status line).
Tap: opens it. Gone: the title, "Deleted", not a button.

**The origin chip**: under the header of a child thread: "↳", the
parent's dot, its title. Tap: opens the parent.

**The thread list**: a child's row has a line over its title, "↳
‹parent title›".

## Motion and touch

One meaning each; still under Reduce Motion, where the words carry it.

| What happened | What moves |
|---|---|
| A task started | Its chip pops into the dock |
| A task is writing | The trace steps left; the new bar grows |
| A task ended | The trace gives way to the outcome mark; four seconds later the chip leaves; a line rises in the timeline; a success or failure haptic if its output is on screen |
| The turn starts waiting | The pulse cross-fades to the orbit; the last line rolls as it changes |
| A subagent made a call | A mark joins its trail; its line rolls |
| A subagent finished | Its mark resolves; the result fades in |
| The user stops a task | A light impact |

## How we know it works

- `swift test` in `ios/NanodeKit` passes, the new fixtures included.
- The mapper's rules above each have a test in `NanodeAppTests`, and so
  does the log reader (escapes, `\r`, partial lines, the cap).
- Demo scenes show every state with no backend: `tasks`, `waiting`,
  `task-output`, `task-failed`, `tasks-asleep`, `agents`, `agents-done`,
  `agent-sheet`, `started`, `child`.
- The handoff's three scripts run from the app against the local stack.

## Must not break

- A turn with no background work looks exactly as it did.
- No colour, opacity, shadow or gradient is written outside the design
  system; no hue on words; a mark never stands without words or a label.
- Task output is never written to the store or a log.
- The task routes are never called for a thread that is not active, and
  never wake one.

## References

Web notes and Mobbin notes from the research are kept with the phase's
report (`docs/reports/ios-phase-e.md`).
