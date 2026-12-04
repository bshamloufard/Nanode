# iOS phases A and B: where they stand

Written 2026-12-04 by the orchestrator of the iOS track, at a checkpoint:
phase A is done; phase B's exit test passes against the local stack and
has **not** been run against the real services. Branch `ios-phase-a-b`,
not pushed.

## What was built

| Part | Where | State |
|---|---|---|
| The local stack on a Mac | `scripts/mac-dev-up.sh`, `scripts/mac-dev-env.sh`, `images/dev/` | Runs in a Linux container (the daemon needs Linux's `/proc`); every port is reachable from the simulator at the same number on `127.0.0.1` |
| The app's architecture | `docs/decisions/0022-ios-app-architecture.md` | Provisional; includes how each part of the design meets what the backend has |
| Wire types | `ios/NanodeKit/Sources/NanodeProto` | A port of `nanode-proto`'s client and event types; decodes every fixture |
| The log and the timeline | `ios/NanodeKit/Sources/NanodeSync` | `ThreadLog` ported from `crates/nanode-cli/src/log.rs` with its tests; a pure reducer from events to what a thread shows |
| Sign-in, API, socket, store, engine | `ios/NanodeKit/Sources/NanodeClient` | Supabase password sign-in, Keychain, every HTTP route, the WebSocket with resume, SQLite, the outbox |
| The screens | `ios/App` | Sign-in, thread list, new thread, thread, approval sheet, settings (minimal), and the machine panel as a shell. Rebuilt in SwiftUI from the owner's prototype; `-demoScene …` runs them on sample data |
| The live model | `ios/App/Model` | The engine mapped onto the screens |

`swift test` in `ios/NanodeKit`: 154 tests pass (35 + 58 + 61).

## The exit test

*Cutting the network mid-stream leaves no gaps or duplicates after
reconnect.* `ios/Tests/exit-test-b.sh` runs it on the real app in the
simulator against the local stack, and compares the events in the app's
SQLite file with the server's log as the command-line client reads it.

| Case | Result |
|---|---|
| The relay between app and control plane killed while text streams (no close frame), down until the turn ended, then back | **Pass.** `seq` 1…14 once each, identical type, `turn_id` and data; the screen showed "Offline" with the partial text, then the whole turn |
| The app killed while text streams, launched again after the turn ended | **Pass**, the same comparison. It resumed from its stored position and reopened the thread |
| A cut during the replay of a resubscribe | Not run on the app. Covered by the engine's unit tests against a scripted socket only |
| Once against the real services | **Not run.** It needs the owner to sign in (the app takes the owner's own password, which an agent must not handle) |
| Push (register, tap handling) | Not built; it is phase C's |

Everything above is proven against stand-ins only.

## Open at this checkpoint

- **The second-agent review** of sign-in, stored credentials and resume
  is in `ios-phase-a-b-review.md`. The store and the resume path stand;
  it found one blocker (a `resync` whose page fails loops without
  backoff) and seven faults to fix around it (message order after a
  transient error, a thread-list race that can delete unsent messages,
  redirects on the sign-in request, and four smaller ones). **None is
  fixed yet**; fixing them is the next piece of work, before the pull
  request merges.
- **Not built in phase B's scope:** nothing known. **Thin:** Settings is
  account, server and sign out only; artifacts show as cards but do not
  open (phase C); "Needs you" knows only the approvals of threads opened
  on this device since launch (the backend lists pending approvals
  nowhere; handoff, gap 2).
- **Seen while testing:** a thread just created answers `cold` for a
  moment before it wakes; the composer's field autocorrects; with the
  Mac heavily loaded a simulator launch took over 20 seconds.
- **Where the documents were wrong:** `docs/ios-handoff.md` section 1
  says nobody has run the stack on a Mac (it now runs, in a container),
  and that `dev-up.sh` prints `export` lines (it prints an `eval` line
  that does not work from the Mac; use `scripts/mac-dev-env.sh`).

## Needed from the owner

1. Which name the app carries: Nanode (used now, bundle id
   `dev.nanode.app`) or Tern (the design's).
2. To run the exit test against the real services: copy
   `ios/Config/Local.xcconfig.example` to `Local.xcconfig`, fill in the
   control plane's address and the Supabase address and publishable key,
   build, and sign in in the simulator.
3. The Apple developer team (for a build on the phone), the push key and
   the GitHub App, as the build plan lists them, for phases C to E.
