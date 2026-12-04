# iOS phase D: where it was paused

Written 2026-12-04 by the orchestrator of the iOS track, when the owner
paused the work. Phase D is **not finished** and its exit test has not
been run. Branch `ios-phase-d`, on top of `ios-phase-c`; not pushed. The
spec is `docs/specs/ios-d-terminal-and-connectors.md`.

## Done

| Part | State |
|---|---|
| Terminal channels in the engine (`ios/NanodeKit/Sources/NanodeClient/Terminals.swift`): open, input, resize, detach, and a stream that ends with why | Done and tested (scripted socket, and live against the local stack: the agent's terminal opened on a sleeping thread in under a second; a terminal of the user's own ran a command; a reattach after a cut brought the scrollback again). Not reviewed by a second agent yet |
| A download that writes an artifact straight to a file (`APIClient.download(_:to:maxBytes:)`) | Done and tested. The app does not use it yet |

## Written, and not yet proven

All of this is in `ios/App`, builds, is reachable from the interface and
has demo scenes (`-demoScene settings`, `github`, `secrets`,
`delete-account`, `files`, `diff`). **Only the settings sheet has been
opened against the local stack, and nothing here has yet sent a change
to the server.**

| Part | What exists |
|---|---|
| Settings | The full sheet: model, threads at once, longest turn, idle timers, budgets (typed in dollars, kept as whole micro-dollars), notification choices with the system's permission, usage for the month by thread. Each change is sent alone and put back on a refusal. Live: the sheet shows the dev user's settings as the server has them |
| GitHub | Linking starts on a tap, in an `ASWebAuthenticationSession` with the scheme `nanode`; a code is taken only from that session, from an incoming `nanode://github-link` while this app's linking is in progress, or from a field shown only then; unlinking asks first; the new-thread picker offers linking |
| Secrets | Names and dates; a secure field whose value is sent once and dropped; the paragraph on where a secret goes; the name checks |
| Delete account | What is and is not deleted, the email typed, a second confirmation, then the call and a local sign-out. Not run |
| Files and changes | A workspace browser and a diff view from the thread's header; the "Changes" card after a turn, counted from the diff |

## Not started

- The terminal screen (an emulator in the machine panel, the list of
  terminals, the sentence about the agent seeing what is typed, the
  rules on what the emulator must not answer).
- Checking approvals, a push to the default branch and a pull request's
  card against the local stack.
- The second-agent review of phase D, and the exit test.

## To resume

1. In the app against the local stack: an out-of-range setting, a budget
   reaching the sidebar, the default model reaching the new-thread
   screen; one fix to check (the duration editor's Save was hidden by
   the number pad).
2. GitHub: unlink from the app, start linking, fetch a code as the dev
   user with `curl` and the fake's cookie, hand it over with
   `xcrun simctl openurl booted 'nanode://github-link?code=…'`; the same
   address again with no linking in progress must do nothing; a mistyped
   code must say "start again". Link codes are bound to the user, not to
   one install address, so a code fetched by the command-line client
   works. The running stack has no `NANODE_APP_LINK_URL`, so its page
   only shows the code.
3. Secrets, files and the diff, live; then approvals and a pull request.
4. Switch the artifact opener to the file download.
5. The terminal screen, then the review, then the exit test.

The local stack was left as it started: settings at their defaults,
GitHub linked as `acme` with `acme/web`, no secrets.
