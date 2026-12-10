# iOS phase E: background work

Written 2026-12-09 by the orchestrator of the iOS track. Branch
`claude/ios-background-work`, on top of `origin/main`; not pushed.
**Everything here ran against the local stack with the scripted fake
model and in the simulator only**: no real model has driven these
features, and nothing ran on a phone or on Daytona.

The design, the options it weighed and why are in Notion, "Nanode iOS:
background work, design" (its section "What the build changed" lists
every place the build moved away from the first draft). What is built,
state by state and string by string, is
[`docs/specs/ios-e-background-work.md`](../specs/ios-e-background-work.md).

## What was built

| Part | Where |
|---|---|
| Protocol types for tasks, subagents, forks and started threads; every new fixture decodes | `ios/NanodeKit/Sources/NanodeProto/` |
| A thread's task list in the sync layer (`caught_up.tasks`, then `task.*` events), and the three task routes in the client | `ios/NanodeKit/Sources/NanodeSync/`, `NanodeClient/` |
| The mapping, pure and tested: what the thread is doing, steps split from agents, task moments, started threads, origins | `ios/App/Model/ThreadMapper.swift`, `ios/App/ViewState/BackgroundState.swift` |
| Sampling of running tasks while one is on screen, and one read of the list when the open thread wakes | `ios/App/Model/TaskWatcher.swift`, `TaskSampler.swift` |
| **Tasks**: the dock of chips above the status pill, the waiting pill, the Tasks sheet, a task's output page with stop | `ios/App/Screens/Tasks/`, `Screens/Thread/StatusPill.swift` |
| **Subagents and forks**: one Agents card per fan-out, a row per agent with its current call and a trail of its calls, a sheet per agent | `ios/App/Screens/Agents/` |
| **Started threads**: the card in the parent, the origin chip and trigger card in the child, the origin line in the thread list | `Screens/Thread/StartedThreadCard.swift`, `Screens/Sidebar/ThreadRowLabel.swift` |
| A log reader: sixteen colours, bold, dim, `\r`, every other escape dropped, a cap on what is held | `ios/App/Model/TaskLog.swift` |
| One follow-the-end behaviour for the timeline and the log | `ios/App/DesignSystem/FollowsEnd.swift` |
| Demo scenes for each state, with no backend | `ios/App/Sample/SampleBackground.swift` |

## What it looks like

Captions say which shots are from the local stack ("Live") and which are
demo scenes.

![Tasks](ios-phase-e/1-tasks.png)
![How tasks end](ios-phase-e/2-tasks-ended.png)
![Asleep and lost](ios-phase-e/3-asleep-and-lost.png)
![Agents](ios-phase-e/4-agents.png)
![Threads](ios-phase-e/5-threads.png)

## How it was verified

**Tests.** `swift test` in `ios/NanodeKit`: 126 tests in 10 suites pass.
The app's logic tests (`xcodebuild test -scheme NanodeAppTests`): 126
tests in 17 suites pass. Each mapping rule in the spec has a test, and
so does the log reader.

**Live, from the app in the simulator against `scripts/mac-dev-up.sh`.**
The handoff's three scripts, and four more written for states they do
not reach. A thread was started from the app with the scripted prompt
(`-devNewThread`), and every screen was looked at.

| State | How it was reached | Seen |
|---|---|---|
| Task running, turn waiting on it | handoff script 1 | Dock chip with a moving trace; pill "Waiting for Test suite" with its last line; "Stop waiting" |
| Task finished, agent resumes | same | A quiet line "Test suite finished"; the pill returns to Working, then Done |
| Task failed | a command that exits 1 | "Migration check failed · exit 1 · 6.0s"; its output page ends in the red error and "Failed · exit 1" |
| Task stopped by the user | "Stop task" on the output page | "You stopped it"; the timeline line; pressing twice is harmless |
| A task with `notify: false` | a dev server left running | A chip and no waiting pill; the turn ends while it runs |
| Four subagents at once, one a fork | handoff script 3 | One Agents card, four rows changing independently, the `FORK` tag, each result in place when it ends |
| A thread the agent started | same | The card in the parent with the child's live row; the child's origin chip and trigger card; there and back by tap |
| Parent deleted | deleted from the thread list | The child's chip and origin line go |
| Machine paused | "Pause now" in the machine sheet | Chips show a pause mark; pill "Paused"; the timeline stays at its end |
| App started while paused | relaunch | No chip (the server lists no tasks then, see below); on wake the list is read and the chip returns |
| Machine shut down, then woken | the idle timer cut to seconds in the local database | "Shut down", no chips; on wake "Restored on a new machine" and "Dev server was lost with its machine" |

**Demo scenes** (`-demoScene <name>`) for what the fake model cannot
reach or what needs exact content: megabytes of output, escape codes, a
very long title, timed out, stopped by the agent, a failed agent, a
deleted child, the Tasks sheet asleep. Each was looked at at the default
text size; the waiting thread, the Agents card, the output page and a
child thread also at the largest size the app allows (which is how the
output page was found to ignore the app's limit, now fixed).

**Not verified.** VoiceOver was not listened to (every mark has a label
in code; nobody heard it). Reduce Motion was not switched on in the
simulator (each animation is gated on it in code). Haptics cannot be
felt in the simulator. Offline was seen only as a demo state.

## The handoff's open questions

1. **Stream task output over the socket?** No. Reading every 1.5 s while
   the page is open is fine. `last_line` on `TaskInfo` would help more.
2. **Answer a subagent, or see its text?** No. Its current call, its
   trail and its result are enough to follow it.
3. **Read-only subagents?** Nothing for the app to show, except that the
   Changes card cannot say which agent changed a file.
4. **Should a started thread report back to its parent?** Not for the
   user's sake: the card in the parent already shows the child live.
5. **Should a finished task wake an idle agent?** The app does not need
   it. The end is a line in the timeline.
6. **User-started linked threads?** Not now: the link means "an agent
   started this".
7. **A push when a task ends or a thread is started?** No new push.
   Worth another look for a task that fails with no turn open.

## Asked of the backend

None of these is worked around in the app. Each is the smallest change
that would close a gap found while running it.

1. **Keep the hub's task list through a pause.** `unregister_daemon`
   clears it, so `caught_up.tasks` is empty for a paused thread. A
   client that connects during the pause shows no tasks until the wake.
   Not clearing it for a warm pause is enough.
2. **`last_line` on `TaskInfo`.** One list request would then feed every
   chip and the waiting pill; today the pill's line costs an output read.
3. **Say that a run is held for a task.** The app infers "waiting" from
   "a turn is open, nothing is open in it, the agent spoke last, and a
   task with `notify` runs". The daemon knows it outright.
4. **A waiting state for the thread list.** A row can only say
   "Running"; the thread screen says "Waiting for …".

## What is left

- **A real model.** Only the scripted model has run this. Titles,
  prompts and results from a real one will be longer and messier than
  the scripts'; the long-title and long-result paths are covered by demo
  scenes only.
- **A status-bar tap on the log.** In the timeline it goes to the top
  and stays there. In a task's output it did not move the log in the
  simulator; not looked into. A finger scroll works in both.
- **Loading earlier output** keeps the reader's place to within a few
  lines, not exactly.
- **The dock is not shown while the composer is open.** Deliberate, but
  it means a task that ends while you type is seen only in the timeline.
- **Light mode.** The app is dark only; nothing here was designed for
  light.
- A sign-in oddity on the very first launch of a fresh install with the
  dev launch arguments was seen once and not investigated.

## Running it

```sh
scripts/mac-dev-up.sh                       # the local stack, fake model
cd ios && xcodegen generate
xcodebuild -project Nanode.xcodeproj -scheme Nanode \
  -destination 'platform=iOS Simulator,name=iPhone 17 Pro' \
  -derivedDataPath .build-sim -skipPackagePluginValidation build
# A demo scene, no backend:
xcrun simctl launch booted dev.nanode.app -demoScene waiting
# Against the stack, starting a thread from a scripted prompt:
. .nanode-dev/app.env
xcrun simctl launch booted dev.nanode.app -nanodeURL "$NANODE_URL" \
  -supabaseURL "$SUPABASE_URL" -publishableKey "$SUPABASE_PUBLISHABLE_KEY" \
  -devEmail "$DEV_EMAIL" -devPassword "$DEV_PASSWORD" \
  -devRepo acme/web -devNewThread "$(cat prompt.txt)"
```

Scenes: `waiting`, `tasks`, `tasks-list`, `task-output`, `task-failed`,
`tasks-asleep`, `agents`, `agents-done`, `agent-sheet`, `started`,
`child`.

To see a machine shut down locally, the idle timers have floors (60 s to
pause, an hour to shut down) that the settings route enforces; the
shut-down timer was set to seconds directly in the local database and
put back afterwards.

## Research

Notes from the web (how other agent products show background work, and
where they got it wrong) and from real app screens are kept beside this
report: [`research-web.md`](ios-phase-e/research-web.md),
[`research-mobbin.md`](ios-phase-e/research-mobbin.md).
