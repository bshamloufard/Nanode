# Phase 6 correctness review

Branch `phase-6-terminal-and-connectors` at `c9f725315311ddf017fce3f6dec4ab26dec906c3`, diff `phase-5-screen..phase-6-terminal-and-connectors` (`phase-5-screen` is `c4b40d3f`). `crates/nanode-e2e`, `crates/nanode-cli` and `scripts/dev-up.sh` are left out because they are still being written.

I reviewed the diff mainly by reading the code, the two migrations, the contracts in `docs/contracts/`, decision 0019, decisions 0016 to 0018 and the briefs `docs/specs/p6-*.md`. I also ran a few small experiments with bash and python3 in a scratch directory. I built nothing and ran no tests from the repository. This review covers correctness under failure, restart, concurrency and load. Security is covered by a separate review. Where the code and a contract differ, the contract wins unless the difference is listed as a proposed contract edit.

- "Confirmed (reading)" means I traced the faulty sequence line by line in the code.
- "Confirmed (running)" means I also reproduced the key step. I ran the real `AGENT_RC` from `term/shell.rs` in an interactive `bash` under a python pseudo-terminal and fed it the daemon's own payload bytes.
- "Suspected" means the fault depends on timing or on outside behaviour that I did not check.

The known issue that `git.diff` may take 60 s while the control plane waits `workspace_timeout` (10 s) is not repeated here.

## Findings

### Confirmed

| # | Sev | Where | Finding | Status |
|---|-----|-------|---------|--------|
| C1 | high | `nanode-daemon/src/secrets.rs:186-190`, `core.rs:2219-2264` | When a `secrets.changed` arrives while a `secrets.list` is out, the answer leaves `Asking.out` set and sends nothing. Every later change and reconnect is then ignored for the life of the daemon. New and rotated secrets never reach terminals or the harness, and are never added to the scrub list. | confirmed (reading) |
| C2 | medium | `term/shell.rs:42-57` (`__nanode_take`) | A command that is not complete (an open quote, a missing `fi` or `done`, a here-document without its end word) leaves the agent's shell at the `PS2` prompt. No `p` mark comes. `bash.run` waits until its timeout, or forever without one. Pi's own `bash` fails such a command at once. | confirmed (running) |
| C3 | medium | `term/procs.rs:241-250`, `term/agent.rs:417-449` | `signal_foreground` finds the foreground group through `stat(tpgid)`, which fails once the group's leader has exited. In `echo x \| sleep 600` the leader is gone, so neither SIGINT nor SIGKILL is sent. A timeout or an abort then ends the agent terminal, and the shell's state is lost. | confirmed (running) |
| C4 | medium | `term/shell.rs:58-78` | The hook that puts the marks back lives inside `PROMPT_COMMAND`. A command that sets `PROMPT_COMMAND=...` (many tools and dotfiles do) removes `__nanode_status` for good. From then on every agent command waits for its timeout, which costs the shell, or hangs without one. | confirmed (running) |
| C5 | low | `term/marks.rs:101-105`, `:157` | After `ESC` and an intermediate byte (`ESC (`, `ESC #`, …) the parser swallows a following `ESC`. Output that ends in such a pair loses the next mark. If that mark is the `p` mark, the command hangs as in C4. | confirmed (reading) |
| C6 | low | `term/shell.rs:58-63` | An empty or whitespace-only command reports the previous command's status, because `PS0` and the command never run and `$?` is unchanged. After `false`, `bash.run("  ")` gives exit code 1. Pi's `bash -c ""` gives 0. | confirmed (running) |
| C7 | low | `nanode-daemon/src/term.rs:597-604` | A `term.open` for a terminal that ended while the open was handled gets a success `res` and no attach. The control plane makes a channel for it. If `terminal.closed` was already applied, that channel never closes. | confirmed (reading) |
| C8 | low | `nanode-control/src/terminals.rs:634-760` (`open_inner`, `wait_for_daemon`) | `term.open` on a sleeping thread waits up to 90 s for the daemon and then up to 60 s more for its answer, so the contract's "`unavailable` after 90 seconds" can become 150 s. Each waiting open polls the database every 100 ms. | confirmed (reading) |
| C9 | low | `nanode-daemon/src/workspace.rs:464-545` (`diff_repo`) | The index copy `.git/nanode-diff-index-<uuid>` is removed only when the diff ends. When the 60 s timeout drops the future, the copy stays in `.git`, goes into capsules, and more copies pile up. | confirmed (reading) |
| C10 | low | `nanode-control/src/store/watches.rs:143` (`record_pushed_branches`), `:241` | Watches are stored with the repository name exactly as the push URL spelled it, but the primary key is case-sensitive. Pushes with two spellings make two watches for one branch. The CI update matches with `lower()`, so one failing run counts on both rows. | confirmed (reading) |
| C11 | low | `nanode-control/src/secrets.rs:303-331` | Every `PUT /v1/secrets/{name}` sends `secrets.changed`, even when the value is the same. The contract says "not when a request changed nothing". Together with C1, this makes the wedge more likely: a client that saves a form of secrets sends several PUTs in a row. | confirmed (reading) |

### Suspected

| # | Sev | Where | Finding | Status |
|---|-----|-------|---------|--------|
| C12 | low | `nanode-control/src/terminals.rs:455` (`terminal_closed`), `daemon_ws.rs` | `terminal.closed` is matched to channels by `terminal_id` only, and the daemon reuses the id `agent` for each new agent shell. A `terminal.closed` for an old agent shell that is applied late (it is applied when acknowledged, and is resent after a reconnect) closes the attach of the new one. The daemon is never told to detach that number. | suspected (timing) |
| C13 | low | `git_proxy.rs` (`OnEnd`), `store/watches.rs:143` | Each push spawns its own task to record its branches. Two quick pushes to one branch can finish out of order, leaving the older `head_sha` on the watch. CI runs on the newer commit are then ignored. | suspected (timing) |
| C14 | low | `store/installations.rs:318` (`delete_github_link`), `:118` (`replace_link`) | `replace_link` takes an advisory lock, and `delete_github_link` does not. A delete that runs during a confirm can leave installation and repository rows with no `github_links` row. | suspected (timing) |
| C15 | note | `nanode-daemon/src/conn.rs` with `nanode-control/src/daemon_ws.rs` | With heavy terminal input and output in both directions at once, each side can block on sending while the other is not reading. I did not find an explicit guard against this. | suspected (load) |

### Notes

| # | Sev | Where | Finding |
|---|-----|-------|---------|
| C16 | note | `nanode-control/src/github.rs:743` (`job_log`) | For a job log over 1 MiB, the quote is the end of the first 1 MiB, not the end of the log, where the failure usually is. This matches the contract's wording ("the end of what was read") but is of little use. |
| C17 | note | `extensions/nanode/index.ts` (`registerBash`), `term/agent.rs` | Differences from Pi's `bash`: a timeout that is not finite or not above 0 is taken as no timeout (Pi refuses it); background jobs are not killed on timeout (Pi kills the whole process group); the tool description says "Commands do not get input" while the contract says stdin is the terminal. |
| C18 | note | `store/watches.rs:87-99`, `store/webhooks.rs:323` | Archived threads still get CI triggers and are woken. `sweep_deliveries` filters on `received_at` with no index for it, so the hourly sweep scans the whole table. A GitHub redelivery of a delivery older than 7 days, whose row is gone, is acted on again. |
| C19 | note | `nanode-control/src/secrets.rs` (`for_daemon`, `for` loop near line 370) | After a key version is dropped from the ring, its secrets are left out of `secrets.list` without a notice, while `GET /v1/secrets` still lists them. Nothing seals old values again under the new key. |

Count: 1 high, 3 medium, 10 low, 5 notes. Of the 19, 11 are confirmed (4 of them by running), 4 are suspected and 4 are notes.

C1 is the only high finding. It silently breaks the main promise of the secrets feature, both setting secrets and redacting them, and normal use is enough to trigger it. C2, C3 and C4 are the ones the agent will meet in normal work. Each turns an ordinary command into a long wait and usually a lost shell.

## Details

### C1. The secrets request state machine wedges (high, confirmed by reading)

`Asking` (`secrets.rs:153-191`):

```rust
pub fn on_change(&mut self) -> bool { if self.out { self.again = true; return false; } self.out = true; true }
pub fn on_answer(&mut self) -> bool { self.settled = true; self.out = self.again; std::mem::take(&mut self.again) }
```

`core.rs:2262` calls `if self.secrets_asking.on_answer() { self.ask_secrets(true); }`, and `ask_secrets(true)` calls `on_change()`.

Sequence:

1. After `welcome`, `on_connect` sets `out = true` and the core sends `secrets.list`.
2. `secrets.changed` arrives before the answer. `on_change` sets `again = true` and sends nothing.
3. The answer arrives. `on_answer` sets `out = again = true`, clears `again` and returns true.
4. `ask_secrets(true)` calls `on_change`, which sees `out == true`, sets `again = true` and returns false. No request is sent.
5. `out` is now true with no request in the core's table. Every later `secrets.changed` only sets `again`. Every reconnect's `on_connect` returns false, because "the one out is sent again by the core", but there is none.

What the user sees: secrets set or changed after that moment never reach new terminals or the next harness start, and their values are never added to the scrub list. A new token then appears unredacted in events, deltas and logs. Only a daemon restart recovers. The trigger is ordinary: two PUTs in a row (C11 makes every PUT a change), or one change while the first request after a connect is out.

The unit test `one_request_at_a_time_and_one_more_after_a_change` calls `on_answer` twice and never calls `on_change` in between. So it checks the flags but not what the core does with them, and it hides the bug. No daemon test sends `secrets.changed` while a `secrets.list` is unanswered.

Smallest fix: in `on_answer`, return `again` and set `out = false`, so that the following `on_change` sends the request. Alternatively, have the core call `add_request` directly when `on_answer` returns true. Add a test of the sequence connect, change, answer, then expect a request on the wire.

### C2. An incomplete command hangs the agent's shell (medium, confirmed by running)

`__nanode_take` puts the command on the readline line, runs `bash -n -c` as a syntax check, and prints the complaint in the `a` mark. Then the `\r` runs the line in the interactive shell. For a complete command with a syntax error, bash prints its error and reaches the prompt with status 2, as intended. For an incomplete command, interactive bash does not fail. It shows `PS2` and waits for more input.

Run against the real rc file (marks received within 2 s of the payload):

```
'echo hi'                 a;1  r  s  p;1;0  r
"echo 'unterminated"      a;2;…unexpected EOF while looking for matching `''   r      (no s, no p)
'cat <<END\nabc'          a;3  r                                                        (no s, no p; bash -n even passes)
'if true; then echo x'    a;4;…syntax error: unexpected end of file  r                 (no s, no p)
```

Only Ctrl-C (`p;N;130`) ended them. In the daemon, `run` waits for the `p` mark. With a timeout, `interrupt` sends SIGINT to the shell's own group (it is in the foreground), the line is dropped, and the command ends after the full timeout as `timed_out` with exit code 130. Without a timeout, it waits until the agent aborts. Pi's `bash -c` fails these at once with exit code 2. Agents produce unbalanced quotes often enough, for example in long `python -c` or `sed` lines.

Smallest fix: when `bash -n` fails, set `READLINE_LINE` to a command that prints the complaint and returns 2 (for example `(exit 2)`, with the complaint already in the `a` mark). The here-document case passes `bash -n` with only a warning. To cover it too, run the command as `eval "$__nanode_cmd"`, which fails at once for an incomplete string and reads a here-document to the end of the string, at the cost of showing `eval …` on the user's screen.

### C3. An interrupt misses a pipeline whose first process has exited (medium, confirmed by running)

```rust
let group = stat(p.tpgid).filter(|g| g.sid == shell).map(|g| g.pgrp)?;
```

This reads `/proc/<tpgid>/stat`, the group leader's entry. In a pipeline, bash makes the first process the leader. When it has exited, `/proc/<tpgid>` is gone while the rest of the group still runs. Experiment with `echo x | sleep 30`: the shell's `tpgid` was 22082, `/proc/22082` did not exist, and the group's only member was `sleep` (22083).

Sequence: `bash.run("echo x | sleep 600", timeout 5)`. At the timeout, `interrupt` calls `signal_foreground(SIGINT)`, which returns None and sends nothing. After 2 s, the check at `agent.rs:433-436` reads `tpgid` straight from the shell, so it sees a group that is not the shell. It calls `signal_foreground(SIGKILL)`, which again sends nothing. After 2 s more, `end_terminal` kills the whole terminal. The result is `state_lost` with exit code 137, and the agent loses its directory, variables and virtual environment. The same happens on abort. `cmd | head`, `yes | cmd` and `cat file | long-job` all have this shape.

Smallest fix: `killpg(tpgid, sig)` without reading the leader, after a check that some process in `/proc` has `pgrp == tpgid` and `sid == shell`. `procs` already scans `/proc` elsewhere.

### C4. Replacing `PROMPT_COMMAND` stops the marks for good (medium, confirmed by running)

harness-pi.md says the shell "puts its part back at the next prompt". But the code that puts it back, `__nanode_marks`, is itself an entry of `PROMPT_COMMAND`. So it can restore `PS0` and `PS1`, but not itself or `__nanode_status`.

Run against the real rc file:

```
PROMPT_COMMAND='history -a'   a;1  r  s  r      (no p from now on)
echo one                      a;2  r  s  r
echo two                      a;3  r  s  r
```

Appending (`PROMPT_COMMAND+=...`) keeps working. Replacing does not: `export PROMPT_COMMAND=...`, sourcing many prompt tools, `exec bash`, or `source ~/.bashrc` from a dotfile that sets it all break it. From then on every agent command runs, but its result never comes. With a timeout, the interrupt finds no foreground job, `end_terminal` kills the terminal and the next command gets a new shell (`state_lost`). Without a timeout, the command waits until the agent aborts. The user's own commands in that terminal look normal.

Smallest fix: in `__nanode_take`, which runs before every daemon command, check that `PROMPT_COMMAND` still starts with `__nanode_status` and `__nanode_marks`, and put them back if not. This covers the agent's commands. To also cover a replacement made by the agent's command itself, the daemon can treat an `r` mark that comes after `s` with no `p` as the end of the command, with an unknown status, rather than wait for a `p` that will not come.

### C5. The mark parser loses a mark after an ESC-intermediate pair (low, confirmed by reading)

In `State::EscInter` (`marks.rs:101-105`) any byte from 0x30 to 0x7e ends the sequence, and every other byte keeps the parser in `EscInter`. That includes 0x1b. A following `ESC ] 6973;…BEL` is then read as the end of the old sequence plus text, and the mark is lost. Output that ends with `ESC` and a byte from 0x20 to 0x2f (binary output, `cat` of a file, a cut escape sequence) puts the parser in that state just before bash prints `PS0` or the `p` mark. Losing the `p` mark makes the command hang as in C4. The chance is about 1 in 4096 for random binary output, and higher for output that ends mid-sequence.

Smallest fix: in `EscInter` (and likewise in `Csi`), treat 0x1b as the start of a new escape (`State::Esc`), as terminals do. Add a test with `"\x1b("` before a mark.

### C6. An empty command reports the previous status (low, confirmed by running)

`''` and `'# comment'` gave `p;N;0` after a success. After `false`, `'  '` gave `p;4;1`. The comment case is the same: `$?` is left as it was. Pi's `bash -c` gives 0 in each case. Smallest fix: in `__nanode_take`, when the command is empty after the syntax check, put `:` on the line.

### C7. A success answer for a terminal that has ended (low, confirmed by reading)

`open()` sends the `res` with `ok: true`, then checks that the terminal is still the same one (`term.rs:600`). If it has ended, it releases the budget and returns without attaching. The contract says an ended terminal answers `terminal_not_found`. The control plane adds a channel on the success. If `terminal.closed` for that terminal was already applied, nothing closes the channel, and the client keeps an attach that shows nothing. Smallest fix: make the check before sending the `res`, under the same lock, and answer `terminal_not_found`.

### C8. `term.open` can take 150 s (low, confirmed by reading)

`open_inner` first waits up to 90 s for the daemon through `wait_for_daemon`, then waits up to 60 s for the daemon's `res`. The contract promises `unavailable` after 90 seconds. Each waiting open also polls the thread row every 100 ms and calls `wake_soon` every 5 s. With many clients opening terminals on cold threads, this is a steady load on the database. Smallest fix: use one deadline of 90 s for both waits, and wait on the hub's daemon-connected notice instead of polling.

### C9. The index copy is left in `.git` after a timeout (low, confirmed by reading)

`diff_repo` copies the index to `.git/nanode-diff-index-<uuid>` and removes it after the git commands end, whether they succeed or fail. The outer 60 s `timeout` drops the future, so the removal never runs. Each timed-out diff leaves a copy of the index (which can be several MiB in a large repository) in `.git`, and capsules carry it. Smallest fix: hold the path in a guard that removes the file on drop, and remove any `nanode-diff-index-*` files left over when the daemon starts.

### C10. Watches by repository name are case-sensitive (low, confirmed by reading)

`record_pushed_branches` stores `repo_full_name` as the push URL spelled it. The key `(thread_id, repo_full_name, branch)` compares exactly, and GitHub names compare without case. A push to `Org/Repo` and then to `org/repo` makes two watches. `apply_ci_failure` updates with `lower(repo_full_name) = lower($2)`, so one failing run adds 1 to both. The `seen` check still keeps the trigger to one per thread, so the effect is double counting and duplicate rows. Smallest fix: store the name as GitHub's API spells it (the linked repository row), or as `lower()`.

### C11. An unchanged PUT still sends `secrets.changed` (low, confirmed by reading)

`put_secret` calls `tell_daemons` after every stored write. The store does not say whether the value changed (each seal has a fresh nonce, so the rows always differ). The contract says the change is sent "not when a request changed nothing". The cost is an extra `secrets.list` for each running thread, plus a higher chance of C1. Smallest fix: open the old row and compare, inside the same transaction, and return a `changed` flag.

### C12. A late `terminal.closed` can close a new agent attach (low, suspected)

The daemon reuses the id `agent` for each new agent shell (contract: "An id is not used twice in a machine's life"). The control plane applies `terminal.closed` when the event is acknowledged and matches channels by `terminal_id` only. Sequence: the agent's shell exits, the daemon emits `terminal.closed` for `agent`, the link drops before the acknowledgement, the next command makes a new `agent` shell and a client attaches to it, and then the event is resent and applied. The new attach is closed with an exit code, while the daemon keeps sending output for its number, which nobody reads. Smallest fix: give each agent shell its own id (`agent-2`, …), or carry a terminal generation in `terminal.closed` and in the channel.

### C13. Out-of-order watch updates (low, suspected)

Each push spawns an `OnEnd` task that writes the pushed branches and their head commits when the push ends. Two pushes a second apart can write in the other order. The watch then holds the older `head_sha`, and `watches_for_run` ignores CI on the real head. Smallest fix: update only when the new commit's push started later (store the push time), or have the update take the thread's row lock in order.

### C14. Deleting a GitHub link during a confirm (low, suspected)

`confirm_github_link` runs `replace_link` under `pg_advisory_xact_lock(26472, hashtext(user))`. `delete_github_link` takes no lock. Under read committed, a delete that commits between the confirm's reads and writes can leave `github_installations` and `github_installation_repos` rows without a `github_links` row. Smallest fix: take the same advisory lock in `delete_github_link`.

### C15 to C19

These are listed in the tables above. C17's timeout difference means an agent that passes `timeout: 0` waits forever where Pi would refuse. Its background-job difference means a `cmd &` left running by a timed-out command keeps running in the agent's terminal. Both are small but are differences from the Pi tool that the extension says it copies.

## Contract and spec differences

- daemon-protocol.md, Secrets: "not when a request changed nothing" is not kept (C11).
- daemon-protocol.md, Terminals: "An id is not used twice in a machine's life" is not true of `agent` (C12). Either the contract should say `agent` is reused, or the daemon should not reuse it.
- client-protocol.md, Terminals: "`unavailable` after 90 seconds" can be 150 s (C8).
- daemon-protocol.md, `term.open`: a terminal that ended answers `terminal_not_found`, but can get a success (C7).
- harness-pi.md, "The shared shell": "puts its part back at the next prompt" is true for `PS0` and `PS1` only, not for the `PROMPT_COMMAND` hook (C4). The contract does not say what happens to an incomplete command (C2). It should say it fails at once with exit code 2, as in Pi.
- harness-pi.md: the tool description's "Commands do not get input" disagrees with the contract's "stdin is the terminal" (C17).
- webhooks.md: "the quote is the end of what was read" is met, but a proposed edit is to read the last 1 MiB with a Range request (C16).
- webhooks.md: "from the fourth on it becomes one `notice` event" is read by the code as one notice per failure from the fourth on. If one notice in total was meant, the code needs a flag.

## Untested promises

- No test of `secrets.changed` while a `secrets.list` is unanswered, in the core or end to end (C1).
- No test of an incomplete command, a here-document, an empty command or a comment-only command through `bash.run` (C2, C6).
- No test of an interrupt of a pipeline whose first process has exited (C3).
- No test of a command that replaces `PROMPT_COMMAND` (C4).
- No test of binary output, or of an escape sequence cut just before a mark (C5).
- No test of a `term.open` that races the terminal's end (C7), or of a resent `terminal.closed` for an old agent shell (C12).
- No test of a diff that times out, or of what it leaves in `.git` (C9).
- No test of pushes with two spellings of one repository name (C10), or of two quick pushes to one branch (C13).
- No test of a delete during a link confirm (C14).
- Several daemon terminal tests wait with fixed sleeps (`settle()` is 700 ms; `settled_activity` is 2.5 s; the slow-reader test waits 1.5 s per step). They check that something does not happen, so a slow machine can make them pass when they should fail, rather than flake.

## Checked and sound

### Daemon terminals

- On attach, the `res`, the scrollback and the live output are sent under the state lock, so there is no gap and nothing twice.
- The unsent budget of 1 MiB per connection is reserved before the lock and released on every path. `reserve` passes when nothing is unsent, so one large read cannot stall a connection.
- The lock order is always state, then data.
- User terminal ids are kept in `terminals.pid` and never reused. The ninth user terminal is refused.
- `last_activity` moves only for output sent to an attach and for input.
- A shell's exit ends its session's processes, drains output for 2 s and reports `terminal.closed` with the exit code, except when the daemon ended it.
- Shutdown ends the terminals after the harness and the desktop. A restarted daemon ends what the last one left, using the machine key in `/proc`.

### Agent shell and marks

- Normal commands give `a`, `s`, `p` and `r` in that order. Status, multi-line commands and commands with every kind of byte (all sent as `\xHH`) arrive intact.
- A real syntax error ends at once with status 2 and the complaint in the output.
- A busy terminal fails the command with `busy`. A dead shell is replaced and the result says `state_lost`.
- Output is cut to the limit with `truncated` and `total_bytes`, and the UTF-8 decoder never splits a character.
- The client closing the socket aborts the command.

### Daemon secrets, files and diff

- Reserved and malformed names, and values with a NUL byte, are left out. A failed `secrets.list` starts the harness without secrets and says so once.
- The redactor covers events, deltas, messages to the control plane and the log writer. Old values stay on the scrub list.
- `fs.read` opens with `O_PATH` and checks the real path through `/proc/self/fd`, so no link leaves the workspace. Listings are capped at 2000 with `truncated`.
- The diff uses a copy of the index, so the agent's own index is never changed. The base is the merge base with `origin/<branch>`, then `HEAD`, then the empty tree. The answer is capped at 12 MiB, and at most 4 diffs run at once.

### Control-plane relay

- Channel limits count openings as well as attaches. Openings are released by ticket drop, socket close, give-up and daemon loss.
- `term.attached` is queued before any output. Output that arrives before the attach answer is held, up to 1 MiB.
- An input frame over 64 KiB closes with 1009. A client that falls behind is closed with 4408 past 4 MiB queued. A stalled daemon holds input back rather than buffering it.
- An open answered after its socket closed is detached. A reconnect before the answer retries only a named terminal.

### Control-plane secrets

- AES-256-GCM with the user id and the name in the associated data, and a fresh nonce for each write. A row moved to another user or name does not open.
- The count of 100 is taken under the user's settings row lock, and holds under concurrent writes.
- `secrets.list` is answered afresh and never stored. Only the owner's running daemons get `secrets.changed`.

### GitHub, webhooks and triggers

- Linking: state, callback, confirm page and `replace_link` in one transaction under an advisory lock. Access is checked at use and cached for 5 minutes.
- Webhooks: the HMAC is checked before parsing, the delivery and its work are inserted in one transaction, and the tick leases rows with `SKIP LOCKED`. A failed delivery is retried up to 10 times.
- A CI trigger appears at most once per thread and run attempt, through the `seen` check under the thread's row lock. A passing run resets the count only for the same commit, and the user's message resets it in its own transaction.
- The report reader in the git proxy handles side-band, partial pushes, `ng` lines, deleted branches and reads split anywhere, and passes the bytes on unchanged.

### Migrations

- `20261207000000_secrets.sql` and `20261207100000_github_links.sql`: the cascades are right (user deletion removes every row the phase adds), and the indexes match the main queries, including the partial index on pending deliveries. The DDL cannot be run twice, which is consistent with the other migrations.

## Tests run

No test from the repository was run, as instructed. Experiments, all in the scratch directory, with `bash` and `python3`:

- The real `AGENT_RC`, taken from `crates/nanode-daemon/src/term/shell.rs`, run as `bash --noprofile --rcfile rc.sh -i` under a python pseudo-terminal, with payloads made exactly as `payload()` makes them. This confirmed C2 (three kinds of incomplete command), C4 (replacing and appending to `PROMPT_COMMAND`) and C6 (empty, comment and whitespace commands), and the normal order of marks.
- `echo x | sleep 30` in the same shell, then a scan of `/proc`. The shell's `tpgid` named a pid with no `/proc` entry, while `sleep` was still in that group (C3).

## Not reviewed

- `crates/nanode-e2e`, `crates/nanode-cli` and `scripts/dev-up.sh`, as asked.
- Security questions (token scope, webhook secret handling, path checks as an attack surface), which the separate review covers.
- The fakes in `crates/nanode-fakes`, except where the GitHub tests depend on them.
- The client apps' use of the terminal channels.
- Behaviour on the Daytona provider.
