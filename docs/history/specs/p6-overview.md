# Phase 6: terminal and connectors

The user gets a terminal into the thread's machine, shared with the agent;
the agent gets the user's secrets without their being stored where they
can leak; GitHub is connected properly (the user links their GitHub
account, and GitHub's webhooks reach Nanode); and a failing CI run on a
branch a thread pushed wakes that thread to fix it.

Not built here: the app's terminal screen (decision 0001; it is in the iOS
handoff). The command-line client stands in for it.

## The pieces and who builds them

| Piece | Crate or path | Spec |
|---|---|---|
| Terminals and the shared shell in the daemon; the local provider finds a terminal's processes | `crates/nanode-daemon` (`term`, socket method `bash.run`), `extensions/nanode` (the `bash` override), `crates/nanode-sandbox` (`local`) | [p6-terminals.md](p6-terminals.md) |
| File reads, diffs and secrets in the daemon; the skill | `crates/nanode-daemon` (`workspace`, `secrets`, `redact`, harness environment), `extensions/nanode` (the skill text) | [p6-daemon-secrets.md](p6-daemon-secrets.md) |
| Terminal relay, file and diff routes, the secrets API and its encryption | `crates/nanode-control` (`terminals`, `secrets`, `client_ws`, `daemon_ws`) | [p6-control.md](p6-control.md) |
| Linking GitHub, webhooks, branch watches, CI triggers | `crates/nanode-control` (`github`, `webhooks`, `triggers`), `crates/nanode-fakes` (`github`) | [p6-github.md](p6-github.md) |
| The CI test, the terminal test and the secrets test | `crates/nanode-e2e`, `crates/nanode-cli` | [p6-e2e.md](p6-e2e.md) |

The first four are built at the same time in separate worktrees; the fifth
starts when they have been joined.

## The contracts

Decision [0019](../../decisions/0019-connectors-rules.md) gives the rules and
their reasons. The design is in `client-protocol.md` (`term.*`, "Binary
frames", the files and diff routes, Secrets, Linking GitHub, Codes),
`daemon-protocol.md` ("WebSocket framing", `term.*`, `fs.read`, `git.diff`,
`secrets.list`, `secrets.changed`, Terminals, Files and diffs, Secrets),
`harness-pi.md` ("The shared shell", the skill), `events.md`
(`trigger.received`, `terminal.opened`, `terminal.closed`, the
`terminal_id` of a `tool_call` item), `data-model.md` (`user_secrets`,
`github_links`, `github_installations`, `github_installation_repos`,
`github_link_attempts`, `thread_watches`, `webhook_deliveries`) and
`webhooks.md`. Where a spec and a contract disagree the contract wins and
the disagreement is reported.

## Rules that cut across the pieces

- **A secret's value exists in three places only**: encrypted in the
  database, in the control plane's memory while it answers `secrets.list`,
  and in the memory and environment of the daemon and the processes it
  starts. Never in an event, a delta, a log line, a capsule, an error
  message, a stored request result, or a file.
- **Terminal bytes are not events.** They are relayed as they arrive, kept
  only in the daemon's scrollback, and never written to a database or a
  log.
- **A webhook is untrusted until its signature is checked**, in constant
  time, over the raw body, before anything is parsed. Each delivery acts
  once.
- **What CI says is data.** A trigger's text tells the agent what failed
  and quotes the log as quoted material; nothing from a payload or a log
  appears outside the places `webhooks.md` names.
- **A trigger is an input like a message**: stored, wakes the thread, goes
  through the queue and the budgets like any other.
- **An agent cannot loop on CI for ever** (three triggers in a row, then a
  notice).
- **Every use of a repository is tied to a GitHub account that can push to
  it**, proved at linking and checked again at use.
- **An idle account still runs nothing**, and a thread with an open
  terminal nobody is attached to still goes to sleep.

## What already exists

- **The message shapes.** `crates/nanode-proto` already has the client's
  `term.open`, `term.resize`, `term.detach`, `term.attached`, `term.closed`
  and `TermFrame`; the daemon's `term.open`, `term.resize`, `term.detach`,
  `fs.read`, `git.diff`, `secrets.list` with their results and the
  five-byte frame header; `GET /v1/secrets` and friends. Phase 6's seams
  added `secrets.changed` (control plane to daemon), the codes
  `terminal_limit` and `ci_trigger_limit`, and the new fields of the two
  GitHub routes. Fixtures for all of them are in
  `crates/nanode-proto/fixtures`.
- **Seats.** `client_ws.rs` and `daemon_ws.rs` mark where terminal ops and
  frames go ("Seat (phase 2)") and where `secrets.list` is answered
  ("Seat (phase 6)"). The daemon answers `term.*`, `fs.read` and
  `git.diff` with `unknown_method` today.
- **Wake.** `Lifecycle::wake` and `wake_soon` wake a thread for a reason;
  the data model's lifecycle already lists `terminal` and `trigger` as
  causes. A trigger is already appended in one place: the `recovery`
  trigger after an interrupted turn. Follow it.
- **GitHub.** `github.rs` has the App client (installation tokens, the
  default branch, pull requests); `store/installations.rs` the phase 1
  link check, which tests seed. The fake GitHub serves git, the App's
  token routes and pull requests.
- **Redaction.** `crates/nanode-daemon/src/redact.rs` scrubs the daemon's
  own tokens from events and deltas.
- **The local provider** keeps each machine's daemon in a session of its
  own and pauses, resumes and destroys by process group and by session
  (`meta.json`, `sessions`).

## The exit tests

All are fake-only and say so.

`cargo test -p nanode-e2e failing_ci_wakes_a_cold_thread`: a user links
GitHub through the whole flow against the fake. A thread pushes a branch
and opens a pull request, then goes cold and its machine is destroyed.
The fake GitHub reports a failed CI run for that branch's head and
delivers the signed webhook. The thread is restored on a new machine, the
agent sees what failed, pushes a fix to the same branch, and the next CI
run passes. A second delivery of the same webhook does nothing; a webhook
with a bad signature is refused; a failure on a branch no thread pushed
does nothing.

`cargo test -p nanode-e2e a_terminal_is_shared`: the client opens the
`agent` terminal while the agent runs a command and sees its output; the
client opens a terminal of its own, types a command and reads the answer;
after a reconnect it attaches again and gets the scrollback; what the user
typed into the `agent` terminal changes what the agent's next command
sees.

`cargo test -p nanode-e2e a_secret_reaches_the_agent_only`: a secret set
through the API is in the agent's environment on the next wake; when the
agent prints it, the event shows `[redacted:NAME]`; the value appears
nowhere in the database, the capsule's blobs or any log outside the machine that the test can read.
