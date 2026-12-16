# Spec: phase D of the iOS app, the terminal and the connectors

iOS build plan, phase D: the terminal, approvals, linking GitHub,
secrets, settings and usage. Two implementers (the package's terminal
channel; the app's screens), then a second agent reviews. Read
`docs/decisions/0022-ios-app-architecture.md` and
`docs/decisions/0019-connectors-rules.md` first, then
`docs/ios-handoff.md` section 6 (Terminal, Settings, GitHub, Secrets,
Files and diff, Approvals), section 8 (items 4 to 9) and section 9, then
`docs/contracts/client-protocol.md` (`term.*`, Binary frames, Linking
GitHub, Secrets). `crates/nanode-cli/src/term.rs` is a working terminal
client; `nanode github`, `nanode secrets`, `nanode files` and
`nanode diff` in `cli.rs` are working clients of the rest.

## What

### In the package (`NanodeClient`): terminal channels

The engine already hands on binary frames and ignores the `term.*` ops.
It gains:

- `openTerminal(threadID:terminalID:cols:rows:)`: sends `term.open` with
  a fresh `req_id` and waits for `term.attached` (or the `error` whose
  `ref` is that `req_id`), up to 90 seconds, since opening wakes a
  sleeping thread. It returns a handle: the channel, the terminal's id,
  its size, and a stream of what arrives on that channel. **A
  `term.open` without `terminal_id` is never sent twice**: after a lost
  answer the caller attaches to the terminal that `terminal.opened`
  announced.
- The stream carries output bytes as they came (not decoded, not
  stored), and ends with why: the shell exited (`term.closed` with
  `exit_code`), this attach ended (`term.closed` without it), or the
  socket was lost. Output for a channel the app does not hold is
  dropped.
- `sendInput(channel:_:)` in frames of at most 64 KiB,
  `resize(channel:cols:rows:)` (2 to 500, 1 to 200, checked before
  sending), `detach(channel:)`.
- After a socket drop every channel is gone. The engine does not
  reattach by itself: the screen that shows the terminal does, with
  `terminalID`, and clears its emulator first, because the server
  replays the scrollback from the start on every attach.
- Terminal bytes never reach the store, a log or an error's text.

### In the app

**Terminal.** In the machine panel's terminal area, and full height on
a tap. An existing emulator (SwiftTerm is the default; read its current
documentation and check each point below against its source, do not
assume).

- The list of the thread's terminals, the agent's first, from
  `caught_up.terminals` kept current by `terminal.opened` and
  `terminal.closed`; a button for a new one; a tool call with a
  `terminal_id` offers "Open in terminal".
- Wherever a terminal is opened, every time, the sentence: *Every
  terminal runs as the agent's user, so the agent can see what you type
  here.* In the agent's terminal also: a program left running there
  blocks the agent's next command.
- The emulator answers no query about the device or the user: no
  clipboard read (OSC 52), no title or icon report, no colour report.
  The cursor's position and the terminal's type and size are fine. It
  never writes the clipboard without the user agreeing each time. A
  hyperlink (OSC 8) shows its target and opens only on a tap, outside
  the app. Unknown OSC numbers show nothing (the agent's shell marks
  each command with OSC 6973).
- Resize on every size change and rotation; a key row for what a phone
  keyboard lacks (esc, tab, ctrl, arrows, and so on), in the design's
  control-bar language.
- `term.closed` with an exit code removes the terminal and says the
  code; without one, while the screen is still open and the user did
  not leave, the screen attaches again (once, then says the thread is
  asleep and that typing a message wakes it). `terminal_limit` says so
  and offers to close one.

**Settings**, as a full sheet in the design's language, from
`GET /v1/me` and `PATCH /v1/me/settings`: the idle timers, threads
running at once, the longest turn, the two budgets, the default model,
the three notification choices (with the system's permission state),
usage for the month by thread, connected accounts, secrets, sign out,
delete account. A value out of range shows the range.

**GitHub.** Linking starts on a tap, opens the chosen address (install,
or authorise for repositories that already have the App) in an
`ASWebAuthenticationSession` with the callback scheme the app registers,
`nanode://github-link`, and sends the code that comes back once with
`POST /v1/github/link`. A code is accepted only from that session's
callback, or pasted on the linking screen while its linking is in
progress; never from anywhere else. Unlinking asks first. The
new-thread picker shows the linked repositories and offers linking when
there are none.

**Secrets.** Names and dates only; a value is typed into a secure field,
sent once and forgotten. Before the first is saved, the paragraph of
handoff section 6 about where a secret goes. The name is checked in the
app for a friendly message; the server has the last word.

**Delete account**, with what will and will not be deleted, an explicit
confirmation, a session refresh just before the call, and sign-out
after.

**Files and changes.** A thread that is awake offers its workspace
(`GET …/files`) as a browser and its changes (`GET …/diff`) as a diff
view, with the design's "Changes" card (files with lines added and
removed, counted from the diff) once a turn has ended. Each turn keeps
its card; one that left the files as the last card has them adds none. A
tap on a file opens, at that file, the diff the card was drawn from: at
once, and as that turn left it, also when the machine has paused since.
They read file by file: the name, the folder, then what changed, with the
line it is at. An empty file says that it is empty. From the thread's
menu both are read from the machine as they are now; asleep, the page
says so. Neither is cached on disk.

## How we will know it works

The orchestrator's exit test on the app in the simulator against the
local stack: *the user links a repository, the agent opens a pull
request on it, and the user types into the agent's terminal from the
phone.*

1. From Settings, linking is started and completes with the code handed
   to the app by `xcrun simctl openurl` while its linking is in progress
   (the fake GitHub has no sign-in form; handoff section 10). The
   repositories appear in the new-thread picker. The same address opened
   again when no linking is in progress does nothing.
2. A thread on the linked repository pushes a branch and opens a pull
   request by script; the pull request's card appears and names its
   host; a push to the default branch raises the approval sheet with the
   repository, branch and both commits, and approving lets it through
   (`git.pushed` follows).
3. The agent's terminal is attached while the agent runs a command and
   shows its output; a terminal of the user's own takes a command and
   shows the answer; after a network cut and reconnect the scrollback is
   shown once; an `export` typed into the agent's terminal is seen by
   the agent's next command; the sentence about the agent seeing what is
   typed is on screen; `printf '\e]52;c;?\a'` gets no answer.
4. A secret set from Settings is never shown again, reaches a terminal
   opened afterwards, and reads `[redacted:NAME]` in the thread when the
   agent prints it.
5. A setting out of range shows its range; the idle timer set to a
   minute puts a thread to sleep; usage shows the month.

## What it must not break

The exit tests of phases B and C. The rules of handoff section 8, of
which this phase adds items 4 (linking), 5 (secrets), 6 and 7
(terminals).
