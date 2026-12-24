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
- **Not tried:** the control key latch with the on-screen keyboard, the
  `terminal_limit` message, delete account (which would delete the
  stack's only user), the default model reaching the new-thread screen
  (the stack offers one model).

## The second-agent review

A second agent read the phase's app code at commit ab60be6 and
SwiftTerm 1.99.3's own source. It found no blocker. It found sound: the
linking (a code is taken only for a linking this app started, sent
once, and nothing else an incoming `nanode://` address says does
anything), the secrets (the value lives only in the secure field and
the one request), the terminal's lifecycle and its use of the
pasteboard, the money arithmetic apart from D2, and the fixes to its
earlier terminal findings.

| # | Severity | What went wrong |
|---|---|---|
| D1 | Should fix, proved | Paste in the terminal never reached the shell: the emulator sends a paste through the same door as its answers, and the answer filter dropped it |
| D2 | Should fix, proved | A budget typed with a decimal comma was saved 100 times too large (`12,50` as $1,250) |
| D3 | Should fix | The terminal decoded inline images (iTerm2's through ImageIO, sixel through SwiftTerm's decoder) from whatever the agent prints, with no tap |
| D4 | Should fix, low | Deleting an account that is already being deleted signed out without wiping the local store |
| D5 | Note | The terminal's link confirmation showed the raw link, which bidirectional characters can make misleading |
| D6 | Note | The terminal answered a few queries that describe the user (light or dark, pixel sizes) |
| D7 | Note | One thread's terminal output could stay on screen under the next thread until a new attach; a huge single line could stall the file and diff views |

## After the fixes

The phase's implementer fixed all seven; the reviewer checked the fixes
and found one hole and six smaller things in them; those were fixed and
the reviewer looked again (its last word is at the end of this section).
"On the stack" means seen working in the simulator against the local
stand-ins; "tested" names a test in the app's new test target; "in code"
means changed and building, not exercised.

The app now has tests of its own (`ios/AppTests`, 30 tests, run in a
simulator; README has the command). They cover the app's pure parts:
the two terminal filters, the paste gate, link and line display, the
image check and typed amounts. The two filters are also tested against
SwiftTerm itself: 9,000 generated streams are fed to a real emulator,
raw and filtered, and the filtered ones must create no image.

| # | What was done | Shown |
|---|---|---|
| D1 | A paste goes through a gate that lets the emulator's bytes out unfiltered only on the main thread and only while the app's own paste call is running (`TerminalSendGate`). SwiftTerm's paste encoder turns ESC and the other control bytes into spaces, so pasted text cannot end the paste early. A tap that moves the cursor and the size report a program asked for also pass now | Tested (`pastePassesTheGate`, `answersOutsideThePasteAreFiltered`, `gateIsClearAfterARetriedPaste`, `pasteCannotBreakOut`; with the gate's paste branch removed two of them fail). On the stack: one line and four lines pasted reach the prompt, the four after the app's own "Paste 4 lines?" |
| D2 | The parser follows the device's locale, knows Indian grouping, and refuses what is ambiguous. Under the field the editor says what Save will keep, written without grouping so it never just repeats the typing (`1,250` shows `$1250.00`) | Tested (a table over four locales). On the stack in German |
| D3 | A filter in front of the emulator drops iTerm2 images (OSC 1337), sixel, and the APC, SOS and PM strings (Kitty's images travel in APC), each replaced by one byte that returns the emulator to its ground state. It holds at most 64 bytes while deciding and cuts any other OSC at 64 KiB. Image artifacts are shown only if they are PNG or JPEG by their first bytes and by ImageIO's reading of the header; anything else can only be saved | Tested, including every split point and the generated streams above. On the stack: a sixel and an iTerm2 image printed in the agent's terminal show `A[]B[]C` and no image. The artifact check: tested on sample bytes, not on the stack |
| D4 | The 409 `account_deleting` answer now ends the session as an account being deleted, which wipes the store, before signing out | In code (read by the reviewer; the stack's only user was not deleted) |
| D5 | One confirmation for every link the app opens (terminal, PDF, thread): the host on its own line as it will be sent (an international name as punycode, a long one cut at the front so its end shows), the address with invisible and bidirectional characters written out as `[U+202E]`, only `http` and `https`, and a host containing `%` refused | Tested. How the sheet looks: in code |
| D6 | No answer to light-or-dark and pixel-size queries; the size report a program asked for goes out with zero pixel sizes. Focus reports stay: the emulator sends them only when the program asked, and they say only focused or not | Tested, including real queries answered by a headless SwiftTerm and then filtered |
| D7 | The emulator is emptied whenever the thread or the selected terminal changes (one setter is the only writer). A line longer than 4,096 Unicode scalars is cut with a marker in the file, diff and text viewers. Bidirectional characters in file names are written out | The cap: tested (a 5 MB line, and one "character" of 400 KB). The reset and the names: in code |
| | A tap on the small terminal already expanded and focused it; typing in the half second while it grows is lost, and the on-screen keyboard was hidden only because the simulator had a hardware keyboard | On the stack |

What the reviewer found in the first round of fixes, all fixed: a sixel
whose header restarts with an 8-bit DCS byte (`ESC P $ 0x90 q …`) still
reached SwiftTerm's decoder (proved; the generated streams now include
that shape and find it when the fix is removed); the line cap counted
characters, not scalars; a percent-encoded host was shown encoded; the
budget preview repeated the typed separators; three places changed the
selected terminal without emptying the screen; no test held the paste
fix; and the GitHub sheet's anchor could crash if the scene had gone.

**The reviewer's last word:** all seven of its second findings are
closed and the second round of fixes brought in nothing new. It ran the
app's tests in a copy on macOS, broke the paste gate three ways and saw
a test fail each time, and ran 150,000 generated streams through the
filter into SwiftTerm with no image created (about 5,500 unfiltered).
It could check nothing on a device or in the simulator.

Phase B's exit test (network cut) passes on the final code. A video
artifact and the live view were opened once each after the first round
of fixes and work.

## Known and left

- Paste asks iOS's own "Allow Paste" each time; the system's paste
  button would avoid it and is not built.
- **Not tried on the stack:** a non-PNG image artifact, the look of the
  link confirmation, a thread change with a terminal open, delete
  account.
- SwiftTerm's two newer releases harden its image decoders; moving the
  pin is worth doing once they are two weeks old. The filter is the
  protection meanwhile.
- What ImageIO's JPEG path decodes inside a file (extra images, gain
  maps) and PDFKit's own decoders were not looked at.
