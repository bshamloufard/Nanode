# iOS phase D: the terminal and the connectors

Written 2026-12-04 by the orchestrator of the iOS track. Branch
`ios-phase-d`, on top of `ios-phase-c`; not pushed. **Everything here
ran against the local stand-ins only**: no real GitHub, no terminal over
a real network or on Daytona, and no real secret key has been tried.
It replaces `ios-phase-d-progress.md`, the note written when the work
was paused half-way.

## What was built

| Part | Where |
|---|---|
| Terminal channels in the engine: open (sent once, never again), input, resize, detach, and a stream of the channel's bytes that ends with why. A channel is a token that is never reused, so a handle kept across a reconnect cannot reach another terminal | `ios/NanodeKit/Sources/NanodeClient/Terminals.swift` |
| The terminal screen: the agent's terminal and the user's own in the machine panel, a switcher, a key row, paste that asks first, attach only while on screen, a new attach clearing the screen first | `ios/App/Model/TerminalController.swift`, `ios/App/Screens/Machine/Terminal*.swift` |
| Settings: model, threads at once, longest turn, idle timers, budgets, notification choices, usage by thread | `ios/App/Screens/Settings/`, `ios/App/Model/AccountController.swift` |
| GitHub linking in a system web authentication session, with the scheme `nanode`; a code is taken only for a linking this app started | `ios/App/Model/GitHubLinker.swift` |
| Secrets: names and dates; a value typed once, sent once, kept nowhere | `ios/App/Screens/Settings/SecretsPage.swift` |
| Delete account: what goes and what stays, two confirmations | `ios/App/Screens/Settings/DeleteAccountPage.swift` |
| The thread's workspace and its changes, and the design's "Changes" card | `ios/App/Screens/Workspace/`, `ios/App/Screens/Thread/ChangesCard.swift` |
| Artifacts downloaded straight to a file, replacing the old one only when whole | `APIClient.download(_:to:maxBytes:)` |

**The first code from outside.** The emulator is SwiftTerm, pinned to
1.99.3 (the newest release at least two weeks old), as decision 0022
foresaw. It runs a build plugin, so a command-line build needs
`-skipPackagePluginValidation` (README). It sits behind a view of the
app's own that lets back to the shell only answers about the terminal's
own state (cursor position, device attributes, sizes, mode reports):
every OSC answer, the window title and the colours are dropped; the
clipboard is neither read nor written on the remote's say-so; a link
shows its target and opens outside the app on a tap.

## The exit test

*The user links a repository, the agent opens a pull request on it, and
the user types into the agent's terminal from the phone.* On the app in
the simulator against the local stack.

| Step | Result | Evidence |
|---|---|---|
| Linking completes with the code handed to the app while its linking is in progress | Pass (done by the phase's implementer; the server's log agrees) | Control plane: `github linking: linked` at 22:29:57 after `simctl openurl`; the repositories back in the new-thread picker |
| The same address with no linking in progress does nothing | Pass (implementer) | No `github linking` line for it, and the account stayed unlinked |
| A mistyped code says start again; a good one pasted on the linking screen links | Pass (implementer; log agrees) | `a link code that is unknown, used, expired or another user's` at 22:30:32, then `linked` at 22:31:07 |
| An agent's own request raises the sheet as the agent's request; approving reaches the server | Pass | The thread's log: `approval.requested` (`other`), `approval.resolved` approved by `user` |
| A push to the default branch raises the enforced sheet; approving lets it through | Pass | `approval.requested` (`push_default_branch`), resolved approved by `user`, then `git.pushed` for `refs/heads/main` |
| The agent opens a pull request and its card appears | Pass | `artifact.created` (`pull_request`) with the fake GitHub's address; the card shows the host and opens outside the app after the address is shown |
| The agent's terminal shows a running command's output | Pass (orchestrator) | Ticks arriving in the panel while the scripted loop ran |
| The sentence about the agent seeing what is typed is on screen | Pass (orchestrator) | In the panel and at full height, with the line about blocking the agent |
| An `export` typed into the agent's terminal is seen by the agent's next command | Pass (orchestrator) | Before the export the agent's command printed `from phone: ` (empty); after it, `from phone: 1` (`seq` 31) |
| A secret reaches a terminal and is hidden in the thread | Pass (orchestrator) | The terminal showed the value; the thread's tool output reads `token: [redacted:DEMO_TOKEN]` |
| A clipboard, title or colour query gets no answer | Pass (orchestrator) | `printf '\\e]52;c;?\\a\\e[21t\\e]11;?\\a'` typed in the terminal: nothing came back at the prompt |
| After a network cut the scrollback is shown once | Pass (implementer) | The relay killed and restarted: "Waiting for the connection…", then one copy of the scrollback |
| A terminal of the user's own takes a command | Pass (implementer; and the package's live test) | |
| A setting out of range shows its range; a budget reaches the thread list; usage shows the month | Pass (implementer) | The server's `setting_out_of_range` for 2,000 hours; the bar in the sidebar; totals equal to `nanode usage` |

Phase B's exit test passes on this code (network cut).

## A fault found in the backend, and fixed

When the model's answer carries no id (the fake model's never does), the
daemon numbered a turn's items from one again in every turn, so a
thread's second turn reused the first turn's ids. A client keys an item
by its id: the app showed the second turn's answer in the first one's
place and lost the first. The daemon's fallback id now carries the end
of the turn's id (`crates/nanode-daemon/src/items.rs`), `events.md` says
an item's id is not used again in a thread, and a test holds it. Real
model answers carry ids, so real threads were not affected unless a
provider omits them. **It reaches real sandboxes only with a new
snapshot.**

## What this does not show

- **Real GitHub.** The session opening GitHub's own pages and coming
  back by itself needs the GitHub App, and `NANODE_APP_LINK_URL` set to
  `nanode://github-link` on the service; on the local stack the fake has
  no sign-in form, so the code was handed over by `simctl openurl` and
  by paste.
- **Typing over a phone's network,** and terminals on Daytona.
- **Not tried:** the paste confirmation, the control key latch with the
  on-screen keyboard, the `terminal_limit` message, delete account
  (which would delete the stack's only user), the default model reaching
  the new-thread screen (the stack offers one model).

## The second-agent review, and where its fixes stand

A second agent read the phase's app code at commit ab60be6 and
SwiftTerm 1.99.3's own source. It found no blocker. It found sound: the
linking (a code is taken only for a linking this app started, sent
once, and nothing else an incoming `nanode://` address says does
anything), the secrets (the value lives only in the secure field and
the one request), the terminal's lifecycle and its use of the
pasteboard, the money arithmetic apart from D2, and the fixes to its
earlier terminal findings.

**The work was paused while these were being fixed. As of this commit:**

| # | Severity | What goes wrong | State |
|---|---|---|---|
| D1 | Should fix, proved | Paste in the terminal never reaches the shell: the emulator sends a paste through the same door as its answers, and the answer filter drops it | **Not fixed.** The way is known: a flag around the paste call lets it through; SwiftTerm's own cleaning already stops a pasted "end of paste" marker |
| D2 | Should fix, proved | A budget typed with a decimal comma was saved 100 times too large (`12,50` as $1,250) | **Rewritten, in use, not tested**: the parser now follows the locale and refuses what is ambiguous. The preview of the parsed amount before Save is not built |
| D3 | Should fix | The terminal decodes inline images (iTerm2's through ImageIO, sixel through SwiftTerm's decoder) from whatever the agent prints, with no tap | **Written, not wired in, not tested**: `ios/App/Model/TerminalOutputFilter.swift` drops those sequences before the emulator. Until it is wired in, the exposure stands. Checking an image artifact's real type before decoding: not started |
| D4 | Should fix, low | Deleting an account that is already being deleted signs out without wiping the local store | Not fixed |
| D5 | Note | The terminal's link confirmation shows the raw link, which bidirectional characters can make misleading | Not fixed |
| D6 | Note | The terminal still answers a few queries that describe the user (light or dark, whether it is visible, pixel sizes) | Not fixed |
| D7 | Note | One thread's terminal output can stay on screen under the next thread until a new attach; a huge single line can stall the file and diff views | Not fixed |
| | Orchestrator's | A tap on the small terminal expands it and does not focus it, so typing goes nowhere until the keyboard button is used | Not fixed |

**To resume:** test the dollar parser and the output filter with their
tables; wire the filter into the terminal's output pipe (resetting it on
every attach); then D1, D4 to D7 and the focus item; then run phase B's
exit test and open a video and the live view once. The local stack was
left as it was: `DEMO_TOKEN` set, GitHub linked to `acme/web`, settings
at their defaults.

## Known and left

- A tap on the small terminal makes it full height; the keyboard comes
  up from its own button. Typing before that goes nowhere, which is easy
  to miss.
- SwiftTerm's two newer releases harden its image decoders; moving the
  pin is worth doing once they are two weeks old (D3 above is the
  protection meanwhile, once wired in).
