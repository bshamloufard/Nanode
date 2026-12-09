# 0026 Background work: tasks, subagents and spawned threads

Date: 2026-12-09. Status: provisional.

An agent often wants to do more than one thing at a time: run the tests
while it reads code, keep a dev server up, hand a search to a helper, or
start a separate piece of work. Nanode had one agent and one shell per
thread. Four primitives are added: a background task, a subagent, a forked
subagent and a background session (a thread started by another thread's
agent). The contracts (`events.md`, `daemon-protocol.md`,
`client-protocol.md`, `data-model.md`) say the same.

**What was decided.**

1. **A background task is a plain process owned by the daemon**, not a
   terminal. Its output goes to a log file capped at 16 MiB, and the last
   256 KiB are kept in memory. Clients see `task.started` and `task.ended`,
   the current list in `caught_up`, and routes to list tasks, read output
   and stop one.
   *Why:* clean output the agent and the user can search, and no shell
   shared with the agent's own commands.
2. **The agent is told when a task ends, at three points inside a turn:**
   appended to its next tool result; when its run is about to end (the turn
   stays open, at most 30 minutes per wait, while a task started with
   `notify` still runs; a new user message or an abort ends the wait); and
   at the start of its next run, for anything that ended with no turn open.
   The agent never polls.
   *Why:* the daemon may not open a turn without an input (decision 0017,
   rule 4), and wake-ups sent after the fact get lost in races in every
   other product that tried them.
3. **Tasks do not keep the machine awake once no turn is open.** A paused
   machine freezes them and its wake resumes them; a machine that is
   replaced loses them. A daemon that starts reports as `lost` the ones it
   can no longer find: those its own machine ran, and those a restored
   capsule lists as running on a machine that is gone. The agent is told
   at its next run.
   *Why:* only inputs keep a machine running (decision 0017, rule 4).
4. **A subagent is a second Pi process owned by the daemon**: one-shot, on
   the thread's model, living inside the tool call that started it
   (`run_subagent`). It returns only its final message, never a made-up
   one. The call blocks; parallel work is several calls in one assistant
   message.
   *Why:* the daemon can kill the whole tree, bound its time and count, and
   show the client what ran; there is no second way to be told it ended.
5. **A fork is the same child started from a copy of the main session**,
   cut before the calling message, with the main agent's exact flags, so
   the prompt cache is reused. Limits are enforced where tools run, not by
   hiding tools. A child cannot start subagents, threads or tasks, ask for
   approval, open a pull request, or use the screen.
   *Why:* the same tools keep the cached prompt valid; a check where the
   tool runs cannot be talked around.
6. **Depth 1 and small caps:** 4 subagents at once, 16 per turn, 30
   minutes each; 8 running tasks; 4 spawned threads per parent between two
   user messages; a spawned thread cannot spawn.
   *Why:* runaway fan-out is the most expensive failure seen elsewhere.
7. **A child's tool calls are ordinary items with `agent_id`**, the id of
   the `run_subagent` item. Its text and reasoning are not in the log.
   *Why:* the user sees everything that ran in their machine, and old
   clients keep working.
8. **A background session is a thread with `parent_thread_id`**, started by
   the daemon's `thread.start`. Its first input is a trigger with source
   `thread`; the parent's log gets `thread.spawned`. The parent is not told
   when it finishes; the person hears through the thread list and push,
   as for any thread.
   *Why:* a thread already is an independent agent with its own machine,
   branch, budget and notifications. A second agent facing the person
   inside one machine would break one turn per thread and the idle rules.

**Considered and not done.**

- Waking an idle agent with a control-plane trigger when a task ends: it
  needs a loop bound and a keep-awake rule, and brings the race back.
- Tasks backed by pseudo-terminals, for live attach.
- Subagents inside the main Pi process.
- Background (non-blocking) subagents.
- Subagents on another model.
- Read-only subagents enforced by the daemon.
- A spawned thread reporting back to its parent, or starting from the
  parent's uncommitted files.
