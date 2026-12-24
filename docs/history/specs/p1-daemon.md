# Spec: the daemon and the Pi extension

Phase 1. One implementer. `crates/nanode-daemon` (binary `nanoded`) and
`extensions/nanode` (TypeScript). Read `p1-overview.md` first, then
`docs/contracts/harness-pi.md` and `docs/contracts/daemon-protocol.md` in
full, `docs/contracts/events.md`, and `docs/research/pi.md` with its
samples in `docs/research/pi-samples/` (captured Pi traffic, a driver, an
extension). Pi is pinned in `harness/` (`npm ci --ignore-scripts` there
gives `harness/node_modules/.bin/pi`).

The crate already has the connection half from phase 0 (boot file, token
file, reconnect, single instance). Keep its behaviour and its tests; replace
its private message types with `nanode-proto`.

## What

1. **Layout and configuration.** `$NANODE_HOME` and `$NANODE_WORKSPACE` as
   harness-pi.md says. The daemon reads its settings from the environment
   before it scrubs it: `NANODE_HOME`, `NANODE_WORKSPACE` (default
   `/workspace`), `NANODE_PI_BIN` (default
   `/opt/nanode/pi/node_modules/.bin/pi`), `NANODE_EXTENSION_DIR` (default
   `/opt/nanode/extensions/nanode`). The local provider passes these.
   **Users.** In a real sandbox the daemon runs as root and everything it
   starts for the agent (Pi, git, later terminals) runs as the
   unprivileged agent user: `NANODE_AGENT_USER`, or failing that the one
   name in the root-owned file `/etc/nanode/agent-user`, which the sandbox
   image provides (a file not owned by root, or writable by group or
   others, is refused). Never `SUDO_USER`: on Daytona that user is a
   sudoer (decision 0015). A named user that does not exist or is root is
   a start-up error, reported as a `notice` with the harness not started.
   With no agent user named, the daemon warns, sends a `notice`, and runs
   children as itself. When the daemon is not root (the local provider,
   tests), children run as the daemon's own user. When it does switch
   users: the workspace, Pi's home and
   session directory and the private git configuration belong to the
   agent user; `state.json`, the session-token file and the control-URL
   file stay root-only; the child gets that user's uid, gid and
   supplementary groups and nothing of root's (`unsafe` is forbidden in
   this workspace: use `std::os::unix::process::CommandExt` and, if
   groups cannot be set safely, start the child through `setpriv`).
2. **After `welcome`** (phase 1 has no restore): write the agent's git
   configuration (identity from `config.git_user`, the `insteadOf` rules
   and the credential helper of daemon-protocol.md, Git; in a private
   global config file under `$NANODE_HOME`, pointed to by
   `GIT_CONFIG_GLOBAL` for everything the daemon starts, with
   `GIT_TERMINAL_PROMPT=0`), clone `config.repo` into the workspace if it
   is not there (base branch checked out), write Pi's `models.json` and
   `settings.json`, the system-prompt addendum and the `nanode` skill,
   start the forwarder, start Pi, wait for `get_state`, then report
   `harness: running` in `status`. A clone that fails is reported as a
   `notice` and the harness still starts, in an empty workspace.
3. **Forwarder** on `127.0.0.1`, port chosen by the OS: exactly the four
   rules of daemon-protocol.md, Forwarder. Streaming pass-through.
4. **Harness driver.** Pi as a child process in its own process group, with
   a scrubbed environment (`PATH`, `HOME`, `LANG`, `TERM`, the Pi and git
   variables above; nothing `NANODE_*`, no token). JSON lines on stdin and
   stdout, split on LF only, lines of any length. Requests paired with
   responses by id. stderr to the log.
5. **Inputs, turns, items, deltas, approvals, other events, harness
   death**: harness-pi.md, table by table. `state.json` is written
   atomically (write, fsync, rename) at the points harness-pi.md names, so
   the input mark survives a daemon restart. Tool output in events is cut
   as events.md says. Item text is kept for the repair deltas after each
   `welcome`.
6. **Event delivery**: the counter `n` per `boot_id`, the buffer of
   unacknowledged events (10,000 events or 64 MiB), resend after `welcome`
   from `acked_event_n + 1`, the `closed_turn_id` rule, `status` on every
   change and every 30 seconds with `last_activity_at` moved as
   daemon-protocol.md (Turn limits) says, the 90-second offline abort.
7. **Control messages**: `input`, `abort` (with `through_input_seq`),
   `approval.resolved`, `token`, and the `shutdown` request. Other
   control-plane requests answer `unknown_method` until their phase.
8. **Local socket** `$NANODE_HOME/run/daemon.sock`, mode 0600 and owned by
   the user the agent's processes run as (so the agent user when the
   daemon is root; the directory stays traversable), JSON lines,
   one request and one response per connection: `git.credential` (answers
   only for the git proxy's host), `pr.open`, `approval.request` (waits for
   the decision), and `nanoded git-credential <get|store|erase>` as the
   git credential helper speaking git's protocol on stdin and stdout.
9. **Extension** (`extensions/nanode/index.ts` and what it needs; no build
   step, Pi loads TypeScript): tools `open_pull_request` (`title`, `body`,
   `head?` defaulting to the current branch, `base?` defaulting to the
   thread's base branch, `draft?`) and `request_approval`; the `tool_call`
   hook for pushes to the default branch described in harness-pi.md. The
   extension holds no logic beyond talking to the socket and shaping the
   tool result. Type-check it in CI terms: `npx tsc --noEmit` against Pi's
   types must pass (add a `tsconfig.json`; put the check in a script the
   workflow can call).
10. **Redaction**: the daemon's own tokens never appear in an event or
    delta (replace exact values with `[redacted:<name>]`). User secrets are
    phase 6.

### Added after the reviews

- **Agent user** (decision 0015): a root daemon runs Pi and everything Pi
  starts as the agent user, named by `NANODE_AGENT_USER` or the root-owned
  file `/etc/nanode/agent-user`, never by `SUDO_USER`. With neither, it
  refuses to run the agent unless `NANODE_ALLOW_ROOT_AGENT=1` (or
  `--allow-root-agent`), which only the local provider sets; the thread
  then carries a warning.
- **Writes into the agent's directories** go through the hidden subcommand
  `nanoded write-files`, run as the agent user, so a root process never
  follows a path the agent controls.
- **Test-only settings**, read only from the environment and never set by a
  provider: `NANODE_TEST_OUTBOX_MAX_EVENTS` (a small outbox, to test the
  full-outbox path) and `NANODE_TEST_OFFLINE_ABORT_MS` (a short wait before
  an offline daemon abandons its turn).

## How we will know it works

Tests run the real Pi against an in-test model server (a canned Anthropic
SSE responder; `docs/research/pi-samples/fake-anthropic.mjs` shows what Pi
needs, write the Rust equivalent in your tests) and an in-test control
plane speaking the daemon protocol with `nanode-proto` types. Mark them so
they are skipped with a clear message when `harness/node_modules` is
absent, and run them with it present.

- A prompt produces `turn.started`, a text item with deltas whose offsets
  add up, `turn.completed` with `harness_usage`.
- A scripted `bash` tool call produces a `tool_call` item with output and
  exit code; cumulative partial output becomes suffix deltas.
- `queue` and `steer` while a turn runs are consumed into it
  (`input.consumed` with the turn's id); an input after idle starts a new
  turn; a `/`-prefixed text is not treated as a command; a refused or
  handled input is recorded as harness-pi.md says. The three behaviours
  harness-pi.md lists as unverified are tested here against the pinned Pi,
  and the document's claims confirmed or corrected in your report.
- Abort: queued inputs are cancelled with the reason, the turn ends
  `aborted`, late inputs at or below `through_input_seq` are cancelled.
- Reconnect: unacknowledged events are resent in order with the same `n`;
  `closed_turn_id` drops that turn's events; repair deltas follow `welcome`.
- Killing Pi mid-turn: the turn fails with `harness_crashed`, Pi restarts
  on the same session, held inputs are handed over again; three crashes
  stop the restarts.
- The forwarder: only `POST /v1/messages`; `Origin` refused; the proxy
  token added and the dummy key not forwarded; `x-nanode-turn` present
  during a turn; the 401 wait-and-retry.
- Git: with real git, a clone through an in-test git server standing in for
  the proxy uses the credential helper and the rewritten URL; the helper
  answers nothing for another host.
- `open_pull_request` called by a scripted model reaches the in-test
  control plane as `pr.open` and its URL comes back as the tool result.
- The daemon's environment and Pi's environment hold no token; the dummy
  key is the only "key" Pi ever has.
- `state.json` survives `SIGKILL` of the daemon between any two events
  without losing the input mark.
- User switching, in a test that runs only when the test process is root
  and a user `nobody` exists (and says so when it skips): Pi's process
  and a `bash` tool run as that user, cannot read the session-token file,
  and can reach the socket.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
and `cargo test -p nanode-daemon` pass; the extension type-checks.

## Must not

- Touch `crates/nanode-control`, `crates/nanode-fakes`, `crates/nanode-proto`
  (except to add a missing wire type with its fixture, reported).
- Put a token in a child's environment, on a command line, in an event, in
  a log line, or anywhere under the workspace.
- Parse Pi's stderr, or depend on Pi behaviour that `docs/research/pi.md`
  does not record without testing it and reporting it.
