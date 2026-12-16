# 0022 The iOS app: how it is built and how the design meets the backend

Date: 2026-12-04. Status: provisional (the orchestrator of the iOS track).
Written at the end of phase A of the iOS build plan, from what was read
and run, and changed as phases B to E find it wrong.

## What was seen first

- The backend does not build on a Mac. `nanoded` uses `O_PATH` and reads
  `/proc` throughout, and so do the local sandbox provider and
  `scripts/dev-up.sh`. The command-line client builds and runs natively.
  So the local stack runs in a Linux container on the Mac
  (`scripts/mac-dev-up.sh`), with its ports reachable from the simulator
  at the same numbers on `127.0.0.1`.
- The Mac has Xcode 27.2 (iOS SDK 27.2) and one simulator runtime,
  iOS 26.5.
- `docs/ios-handoff.md` is accurate enough to design from; where it and
  the code differ the code wins and the difference is listed in the
  phase report.

## The shape

```text
ios/
  project.yml      XcodeGen spec; the .xcodeproj is generated, not committed
  NanodeKit/       a Swift package with no UI, tested with `swift test` on the Mac
    NanodeProto    the wire types: a port of nanode-proto's client and event types
    NanodeSync     ThreadLog (a port of crates/nanode-cli/src/log.rs) and the
                   timeline reducer: events in, what a thread shows out
    NanodeClient   sign-in, the HTTP API, the socket, the on-device store, and
                   the engine that joins them
  App/             SwiftUI: DesignSystem, ViewState (plain values), Screens,
                   Model (engine state mapped to view state)
```

1. **The app renders an event stream and holds no agent logic.** The one
   source of truth on the device is the stored event log. Everything a
   thread shows (items, approvals, artifacts, what became of each
   message) is rebuilt from events by a pure reducer and never stored.
2. **Resume is the command-line client's algorithm, ported with its
   tests.** `ThreadLog` decides what is applied; the store writes an
   event and the new `lastApplied` in one SQLite transaction; a
   resubscribe sends `after_seq = lastApplied`. Nothing else may advance
   the position.
3. **One engine actor owns the socket.** It reconnects with the client's
   backoff, re-reads the thread list after every `ready`, subscribes the
   thread on screen, and resends the outbox with the same
   `client_msg_id`. The interface never talks to the network.
4. **Screens are values in, closures out.** A screen takes a view-state
   struct and an actions struct, so every screen runs on sample data and
   the design can be judged without a backend.
5. **No third-party code in phase B.** `URLSession` for HTTP and the
   WebSocket, the system SQLite through a thin wrapper, Supabase Auth
   over plain HTTPS as the command-line client does it, the Keychain for
   the session and the `device_id` (this device only, after first
   unlock). Phase D adds an existing terminal emulator (SwiftTerm is the
   default) and phase C shows the live view's page in a `WKWebView` with
   a non-persistent data store.
6. **Swift 6, iOS 26.0 and later, iPhone, dark only.** The owner's phone
   decides whether the minimum moves.
7. **Configuration is not in the repository.** The control plane's
   address, the Supabase address and its publishable key come from an
   untracked `ios/Config/Local.xcconfig` (an example is committed) and
   can be changed on the sign-in screen. The cache is keyed by server and
   user and wiped when either changes.
8. **Bundle id `dev.nanode.app`, name Nanode,** until the owner chooses
   (the design calls the app Tern; the local stack's push topic is
   `dev.nanode.app`).

## Where the design and the backend differ

The design ("Tern for iOS, prototype 1") was drawn without the backend in
view. For each thing it shows that the backend has otherwise, or not at
all:

| The design shows | The backend has | The app does |
|---|---|---|
| Thread groups "Needs you", "Running", "Earlier" | `state`, `waiting_for_slot`, `last_seq > last_read_seq`; pending approvals only in a thread's own log | Needs you: a pending approval the device knows of, or a `failed` thread. Running: `waking`, `active`, `pausing`, or waiting for a machine. Earlier: `warm`, `archiving`, `cold`. A waiting thread says it is waiting |
| "14.2 of 40 VM hours" | Usage in micro-dollars and seconds; budgets | This month's spend, with a bar only when a monthly budget is set |
| "VM ready" before a thread exists | No machine until a thread is created | The connection's state in that place |
| "Pick up where you left off" suggestions | Nothing | The three most recent threads, or nothing |
| "Plan first" | No plan mode | Left out; the chips are repository, base branch and model |
| A plan card, "2 of 4" steps | No plan; tool calls as items | Each stretch of work as one sentence that unfolds to its steps, each a tap from its command and output (decision [0034](0034-ios-thread-as-a-story.md)). No count of a total |
| A thumbnail of the live VM in the thread | No screenshot route | A machine card with its state and the newest tool line; the live view itself is in the machine panel (phase C) |
| A decision sheet with options to choose between | Approvals: approve or deny | The same sheet with the request, its details, Approve and Deny. Only a push to a default branch is shown as enforced; every other kind reads as the agent's own request (handoff, section 8) |
| "Changes" with per-file counts, checks | `GET …/diff` (only while the thread is awake), no checks | Counts parsed from the diff when the thread is awake (phase D); no checks row |
| "Open PR #491", "Replay VM" | `pull_request` and `video` artifacts | Artifact cards; the pull request opens outside the app on a tap |
| Touch / Trackpad, a key row | The live view is the vendor's noVNC page | Decided in phase C from what that page accepts |

## What was not followed from the plan, and why

- **Subagents share one checkout instead of a worktree each.** They own
  separate directories (`ios/NanodeKit`, `ios/App`, the scripts) and do
  not commit; the orchestrator commits. A worktree each would mean three
  copies of the Rust `target/` and of Xcode's derived data on one 16 GB
  machine.
- **Phases A and B share one branch and pull request.** Phase A makes
  nothing shippable; its output is this decision.

## What phases C and D added (2026-12-04)

- **The live view is the vendor's noVNC page in a `WKWebView`,** with a
  non-persistent store, held to the one page it was given. The app
  drives it (keys, typed text, view-only) by importing the page's own
  modules; the page has no way to call the app. The rule list that
  blocks loads off the page's origin is compiled into a temporary store
  and deleted, because the address's host may carry its token.
- **Control is the backend's word, not the app's.** The panel is
  interactive only when the backend says the user holds control *and*
  this visit showed the warning. A hand-back is retried until the
  backend confirms it and is remembered across a kill.
- **The first code from outside is SwiftTerm** (pinned to an exact
  version), for the terminal. It sits behind a view of the app's own
  that passes back to the shell only answers about the terminal itself,
  and a filter in front of it that drops inline images before they are
  decoded. Its build plugin needs `-skipPackagePluginValidation` on the
  command line.
- **The app's one address is `nanode://github-link`.** It carries a link
  code in, and does anything only while a linking this app started is in
  progress.
- **A terminal's channel is a token that is never reused,** so nothing
  the interface holds can reach a different terminal after a reconnect.
