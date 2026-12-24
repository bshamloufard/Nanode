# Spec: terminals and the shared shell

Phase 6. One implementer. `crates/nanode-daemon` (a new module `term`; the
`term.*` requests and binary frames in the connection code; the socket
method `bash.run`), `extensions/nanode` (the `bash` override),
`crates/nanode-sandbox` (`local`: finding a machine's processes). Read
`p6-overview.md` first, then `daemon-protocol.md` ("WebSocket framing",
"Requests the control plane makes", Terminals), `harness-pi.md`
("Extension and skill", "The shared shell"), `events.md`
(`terminal.opened`, `terminal.closed`, `tool_call`) and decision 0019
(rules 9 to 11).

## Seams already written

- `nanode_proto::daemon`: `TermOpen`, `TermOpenResult`, `TermResize`,
  `TermDetach`, the frame header, `codes::TERMINAL_LIMIT`.
- Secrets reach a terminal through one function you take at construction
  and call each time a terminal is made:
  `Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>` (the environment
  to add). Another implementer builds what stands behind it; in your
  tests pass a closure. Do not read secrets any other way.

## What

1. **Terminals** as daemon-protocol.md ("Terminals") defines them: a shell
   in a pseudo-terminal as the agent user in the workspace; ids `agent`
   and `u1`, `u2`, …; attaches with numbers; output as binary frames to
   every attached number; input frames; scrollback of 256 KiB sent first
   on attach; `term.resize`; `term.detach`; the limit of 8 user
   terminals; `terminal.opened` and `terminal.closed` events and
   `status.terminals`; the activity rule; the 1 MiB bound on unsent
   output. A terminal ends when its shell exits or at `shutdown`, and all
   of its processes end with it.
   No `unsafe` in our code: use a maintained crate for the
   pseudo-terminal (check it against the workspace's
   `unsafe_code = "forbid"` lint: a dependency may use unsafe, ours may
   not), and check its current API before writing against memory.
   The shell and everything in it run as the agent user, with the
   environment the harness gets (see how the harness is started) plus the
   secrets, and cannot read the daemon's token files.
2. **A pause and a restart.** Terminals survive the control plane's
   connection dropping and coming back (attaches do not). They survive a
   pause of the machine frozen. After a daemon restart they are gone:
   say what happens to their processes, and make sure none is left
   running unowned (the phase 5 code records and reaps the desktop's
   process groups across a restart; follow it).
3. **The shared shell** as harness-pi.md ("The shared shell") defines it:
   the extension's `bash` tool replaces Pi's own, with the same name and
   parameters, and forwards to `bash.run`; the daemon runs the command in
   the `agent` terminal and answers with deltas and a result. Find out
   from the installed Pi (`harness/node_modules`, version 1.7.0) how an
   extension replaces a built-in tool and what Pi's own `bash` returns,
   streams and does on timeout and abort, and match it; say in your
   report what you matched and anything you could not. The tool's
   description tells the model the shell is kept between commands and
   that the user may be watching and typing in it.
   Marks: the shell emits them around each command through its own hooks
   (for example escape sequences carrying a random value made for the
   terminal), so the daemon never guesses from the screen. The command's
   text reaches the shell in a way that survives quotes, newlines and
   here-documents. Say in your report what you chose, what the user sees
   on their screen for one command, and how it fails if a command prints
   something that looks like a mark.
   The `tool_call` item of a command run this way carries
   `terminal_id: "agent"`.
4. **The local provider.** A terminal's shell leads a session of its own
   (a pseudo-terminal requires it), so today's local provider, which
   pauses and destroys a machine by the sessions it recorded at start,
   would miss it. Make the local provider find every process of a
   machine at the moment it pauses, resumes or destroys it, including
   ones in sessions made later, without the daemon's help (for example by
   walking descendants and the sessions they lead before signalling).
   Linux only is fine. Phase 5's tests of pause and destroy must still
   pass.

## How we will know it works

Tests with the in-test control plane of the earlier phases (and the real
Pi where the harness is involved; skipped with a clear message when
`harness/node_modules` is absent):

- a user terminal: open, type `echo hi`, read `hi`; resize is seen by
  `stty size`; two attaches both get output; detach of one leaves the
  other; a new attach gets the scrollback first; the ninth user terminal
  is refused; ids are not reused; `terminal.opened` and `terminal.closed`
  (with the exit code) are appended and `status.terminals` follows;
- the shell and its children run as the agent user and cannot read the
  session-token file (a root-only test of phase 1's kind);
- the environment function's values are in a new terminal's environment;
- a reconnect of the control plane keeps the terminal and its scrollback;
- a slow reader: a terminal printing without end does not grow the
  daemon's memory past the bound, and reading resumes when the
  connection drains;
- activity: an open, unattached terminal printing does not move
  `last_activity_at`; an attached one does; input does;
- `shutdown` leaves no process of any terminal;
- the shared shell, with a scripted `bash` tool call through the real Pi:
  an attached client sees the command and its output; the tool result has
  the output and exit status; a failing command reports its status; a
  long command streams partial output; abort interrupts it; the timeout
  ends it; a command that prints text looking like a mark does not
  confuse the result; a multi-line command with quotes and a
  here-document runs as written;
- state is kept: `cd` and `export` in one command are seen by the next;
  what an attached client types (`export X=1`) is seen by the agent's
  next command;
- a busy terminal: with a program the client started still running, the
  agent's command fails after 10 seconds saying why (make the wait a
  setting the test shortens);
- a dead shell: after `exit` in the `agent` terminal the next command
  runs in a new one;
- the push hook of phase 1 still refuses a push to the default branch;
- every earlier daemon test still passes with the override in place;
- local provider: a machine with an open terminal running a child is
  frozen whole by pause, continues on resume, and nothing of it is left
  after destroy.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test -p nanode-daemon`, `cargo test -p nanode-sandbox` pass; the
extension type-checks (`scripts/check-extension.sh`).

## Must not

- Touch `crates/nanode-control`, `crates/nanode-fakes`, `crates/nanode-e2e`,
  `crates/nanode-cli`, or the daemon's `secrets`, `redact`, `capsule` and
  desktop code.
- Run a shell as root for any of this.
- Write terminal bytes to a file or a log.
- Parse the screen to find where a command ends.
