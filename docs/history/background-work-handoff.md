# Background work: handoff for iOS wiring and UI

> Finished: the app shows all of it. Sections 1 to 3 and 6 live on in
> [ios/background-work.md](../ios/background-work.md).

This page hands the backend for background work to the next phase: wiring it into the iOS app and designing its UI. It says what was built, how a client uses it, how to run it, and what the UI will need. The design and its reasons are in [decision 0026](../decisions/0026-background-work.md). The contracts in [`contracts/`](../contracts/) are the source of truth for every field named here: [events.md](../contracts/events.md), [client-protocol.md](../contracts/client-protocol.md) and, for how the agent side works, [harness-pi.md](../contracts/harness-pi.md). [ios-handoff.md](../ios/client.md) is the brief for the app as a whole; this page adds to it.

Nothing under `ios/` was changed by this work.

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
