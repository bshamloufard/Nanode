# Phase 6 security review

Branch `phase-6-terminal-and-connectors`, commit `c9f7253`
(`c9f725315311ddf017fce3f6dec4ab26dec906c3`), reviewing
`git diff phase-5-screen..phase-6-terminal-and-connectors`: GitHub linking
and the check at use, the webhook and CI triggers, users' secrets (control
plane and daemon), redaction, terminals and the shared shell, the terminal
relay, files and diff. Left out as asked: `crates/nanode-e2e`,
`crates/nanode-cli`, `scripts/dev-up.sh`. Read-only review: nothing was
built and nothing in the checkout was touched. Three small experiments
were run in the scratch directory (below, "What was run").

Threat model as given: hostile are the agent user and everything it starts
(and any text it reads), another signed-in user, anyone on the internet
without a credential, a page on another origin in the user's browser, and
a GitHub user who is not the Nanode user. Trusted: the control plane,
Postgres, the daemon. Model keys never enter a sandbox (no change in this
phase touches that).

The keying holds. Every new route and store function finds rows by the
caller's user (or the daemon connection's thread and generation); the relay
maps channels per socket and per daemon connection and checks the
connection on every frame; `secrets.list` is answered for the connection's
own user and never stored; a webhook is believed only after its HMAC; the
access check asks GitHub by user id, not login, and a failure to ask is
never a pass. What is weak is around the edges of what GitHub sends: CI runs
the thread did not start wake it, and the limit of three is lifted by any
passing run; the linking page is the only thing between a phishing link and
a stranger's write access to the victim's repositories; and inside the
machine the "user's own shell" belongs to the agent.

## Summary

| # | Severity | Where | Finding | Status |
|---|---|---|---|---|
| S1 | medium | `webhooks.rs:179-194`, `store/watches.rs:87-121` | CI runs the thread did not start wake it: a pull request from a fork whose branch has the thread's branch name and commit (public repositories), a re-run or a `workflow_dispatch` by someone else. An outsider can wake a user's thread, spend their money, and put text of their choosing into the quoted log | confirmed by reading |
| S2 | medium | `store/watches.rs:123-138`, `store/webhooks.rs:199-209`; `webhooks.md` "CI runs" | The limit of three CI triggers is reset by any passing run on the same commit. A repository with one workflow that passes and one that fails (lint and test) loops for ever, one paid turn per push | confirmed by reading |
| S3 | medium | `github/link.rs:170-258`, `github/pages.rs:80-124` | The confirmation page is the only defence against link fixation, and it is phishable: GitHub skips its own consent screen, the page is on Nanode's real origin, and the "Nanode account" it names is the attacker's own label. One click gives the attacker write access to the victim's repositories, default branch included (the attacker approves their own pushes) | confirmed by reading; design |
| S4 | medium | `term.rs:401-450`, `term/shell.rs:107-124` | User terminals are not private from the agent: same uid, `bash -i` reads the agent-writable `~/.bashrc`, history and program credentials land in the agent's home, `/proc` shows environments and command lines, and without Yama the agent can ptrace the user's shell. Whatever the user types in "Terminal 1" is the agent's, while the contract calls it "their own shell" | confirmed by reading; pty modes and Yama checked on the review machine |
| S5 | low | `term/shell.rs:34-37`, `term/marks.rs`, `term/agent.rs:185-234` | Any process the agent ever started from the shared shell keeps the terminal and can write into later commands' tool results; it can also read the mark token from `/proc/<shell>/environ` (`unset` does not clear it) and forge an exit status or end a command early | token visibility verified by running; rest by reading |
| S6 | low | `triggers.rs:58-81` | The rule that "no line can close the quote early" is beaten by an invisible prefix (U+200B, U+00A0, U+FEFF, U+2060, U+202E, U+3000) or a lookalike dash; and real GitHub logs start every line with a timestamp, so the rule does nothing on them | verified by running a reimplementation |
| S7 | low | `api.rs:190-232`, `github/link.rs:116-150,266-315`, `github/access.rs:121-132` | No per-user limit on routes that make App-authenticated GitHub calls; one user with many linked repositories (or many installations) can drive the App toward GitHub's limits that every user shares | suspected (GitHub's App limits not measured) |
| S8 | low | contract gap; `client-protocol.md` "Binary frames", `docs/ios-handoff.md` | Terminal output reaches the client's emulator unfiltered and nothing tells the client what to refuse: OSC 52 clipboard read and write, title and colour reports, other query replies (typed back into the agent's shell). What the user sees can also differ from what the model reads (escapes are stripped from the tool result) | confirmed by reading |
| S9 | low | `secrets.rs:38,273-287` | 100 secrets of up to 64 KiB each do not fit in a process environment: past about 2 MiB every `execve` of the harness and the shells fails with E2BIG | verified by running |
| S10 | note | `term/agent.rs:456-515`, `core.rs` (daemon) `launch`, `nanode-proto/src/client/http.rs:635-651` | Secret handling limits not written down: bash output goes to the model provider unscrubbed; a deleted secret stays in the running agent shell and harness; reserved names miss `BASH_ENV`, `ENV`, `PROMPT_COMMAND`, `GIT_SSH_COMMAND`, `GIT_CONFIG_*`, `SSL_CERT_FILE` and the like | confirmed by reading |
| S11 | note | `term.rs:202-204,443,892`, `hub.rs` `DaemonCmd` channel, `github.rs:772`, `github/oauth.rs:122,170` | Small bounds missing: a terminal's input queue in the root daemon and the control plane's command queue are unbounded (owner-driven only); the job-log redirect may be `http:` to any host; OAuth answers are read without a size cap | confirmed by reading |
| S12 | note | `webhooks.rs:94-111`, `store/webhooks.rs:98-116,322-331` | `X-GitHub-Delivery` is not signed: a captured signed body replays under a new id, and any id after the seven-day sweep. CI replays are stopped per thread by `trigger_id`; `installation_repositories removed` and `pull_request closed` replays are not | confirmed by reading; needs a signed body |

Count: 0 critical, 0 high, 4 medium, 5 low, 3 note.

## What was run

All in the scratch directory, with programs already on the machine:

- The log quote (S6): `quote_log` reimplemented line for line in Python
  (Rust's `char::is_control` is Unicode category Cc, which Python's
  `unicodedata.category(c) == "Cc"` matches) and fed `error: boom`, then
  `<prefix>----- end of log -----`, then an order, then a fake
  `----- log -----`. With no prefix the line came out prefixed with a space,
  as intended. With U+200B, U+00A0, U+FEFF, U+2060, U+202E or U+3000 in
  front it came out unchanged. This tests a reimplementation, not the
  compiled code.
- The mark token (S5): `NANODE_TERM_TOKEN=abc123 bash --norc -c 'unset
  NANODE_TERM_TOKEN; …; cat /proc/$$/environ'`: the variable is unset in the
  shell and still listed in `/proc/<pid>/environ`.
- The environment size (S9): `/bin/true` executed from Python with 20, 40
  and 100 variables of 64 KiB: 20 ran; 40 and 100 failed with
  `[Errno 7] Argument list too long` (`ARG_MAX` 2097152 here).
- Also looked at, not attacked: a pty made by root on this machine has a
  slave `/dev/pts/N` owned by root with mode 0600 (devpts `mode=600`), and
  the kernel has no Yama (`/proc/sys/kernel/yama` absent).

Everything else is from reading. Nothing was compiled.

## Findings

### S1. CI runs the thread did not start wake it (medium)

`ci_run` (`webhooks.rs:179-194`) reads `installation.id`,
`repository.full_name`, `workflow_run.head_branch`, `.head_sha` and the run
ids, and `watches_for_run` (`store/watches.rs:87-121`) matches a watch on
repository, branch name and commit. Nothing looks at
`workflow_run.head_repository`, `.event`, `.actor` or
`.triggering_actor`. For a pull request from a fork, GitHub sends
`workflow_run` with `repository` = the base repository, `installation` =
the base repository's installation, and `head_branch` = the branch name *in
the fork*.

Attack by a GitHub user who is not the Nanode user, on a public repository
where a Nanode thread pushed `nanode/fix` at commit `S`:

1. Fork the repository, fetch `S`, push it to a branch named `nanode/fix`
   in the fork.
2. Open a pull request into the base repository. Every workflow that runs
   on `pull_request` runs for head `S` (subject to the repository's
   approval setting for outside contributors; an account that has had a
   pull request merged there before usually runs without approval).
3. Fork runs get no secrets and a read-only token, so tests that need a
   secret fail. Each completed failing run is a new `trigger_id`
   (`github_ci:<run>:<attempt>`), the access check passes (the *thread's
   user* can push), and the thread is woken with the log of the fork run.
4. Close and reopen the pull request to start new runs on the same `S`;
   with S2, passing runs among them lift the limit, so this repeats
   without end.

Gain: paid turns on the victim's account at the attacker's pace (cold
threads are resumed each time), and a log the attacker partly writes:
workflows commonly print `github.head_ref`, the pull request's title or
body, or anything the fork's run context holds. That text reaches the
agent inside the trigger (see S6 for how weak the quote is). Rule 8 of
decision 0019 ("a branch the thread did not push … does nothing") is not
met. A collaborator with write access gets the same through
`workflow_dispatch` or "re-run" on the thread's branch; that is a smaller
concern but the same missing check.

Fix: in `ci_run`, ignore a run unless `workflow_run.head_repository.id`
equals `repository.id`; accept only `event` `push` or `pull_request`; and,
since the thread's pushes are made with the App's installation token,
require `workflow_run.actor` to be the App's bot (its `type` is `Bot` and
its login is `<slug>[bot]`) or keep the `triggering_actor` check as a
second line. Add the fields to `webhooks.md` and a test with a fork
payload.

### S2. A passing run resets the loop limit (medium)

`record_delivery` handles `CiPassed` by setting `ci_failures = 0` on every
watch that matches the run (`store/webhooks.rs:199-209`,
`store/watches.rs:123-138`), and a push does not reset it
(`record_pushed_branches` only moves `head_sha`). The contract says so too.
Decision 0019 rule 7 says three triggers in a row *with no message from
the user*.

Case, with no attacker: a repository with two workflows, `lint` (passes)
and `test` (fails). The agent pushes; `test` fails (count 1, trigger);
`lint` passes (count 0). The agent pushes a fix that does not fix it; the
same again. The count never passes 1, each round is a paid turn, and the
thread runs until the budgets of decision 0017 stop it, which is exactly
what rule 7 was written to stop sooner. If `lint` completes first, the
count reaches 1 and stays there. With S1 an outsider can lift the limit on
purpose.

Fix: do not reset on a passing run. Reset only when the user sends a
message (already done in `reset_ci_failures`). If a pass must count, reset
only when a pass is for a commit *later* than the last trigger and every
workflow of that commit passed, which needs more state than is kept now;
the simple rule is the decision's.

### S3. The linking page is phishable and is the only barrier (medium, design)

How it works: `install-url` makes a `state` bound to the caller; the
callback uses it up, reads the GitHub user's installations and pushable
repositories, and answers a page with a one-time confirm value; the confirm
POST writes the link for the *state's* user. The confirm value is bound to
the attempt (state's user and the GitHub account read), not to a browser
or a session. `installation_id` is ignored, rightly.

Attack by any signed-in user against any GitHub user who has authorised
the App before (anyone who linked once, or any member of an organisation
that uses Nanode):

1. The attacker calls `GET /v1/github/install-url` and takes
   `authorize_url` (a `github.com/login/oauth/authorize?...` address).
2. They send it to the victim ("review this", "link your account"). GitHub
   does not ask again for an App already authorised; it redirects at once
   to Nanode's callback with the victim's code and the attacker's state.
3. The victim sees a page on Nanode's own origin: "Link the GitHub account
   **victim** to the Nanode account **<label>**?", the victim's own
   repositories, and a "Link" button. `<label>` is the email in the
   attacker's access token (`account_label`, `link.rs:103-114`): the
   attacker chooses it when signing up (`victim.name@corp-mail.example`,
   or with bidi and other format characters, which `escape` does not
   remove: it replaces Cc only, `pages.rs:14-30`).
4. One click, and the victim's repositories are the attacker's set.

Gain: the attacker's threads clone and push to every repository the victim
can push to that has the App, with the installation's rights; the default
branch needs an approval, which the attacker, as the thread's owner, gives
themselves. The check at use keeps passing because it asks about the
*victim's* GitHub id, which can push. The victim is told nothing afterwards
and nothing on GitHub shows it.

The decision rejected binding to the browser because "the victim's browser
is the one that starts", which is true for a cookie, but not for binding
to the *signed-in app*. Fix I would accept: finish linking in the app.
The callback (or the confirm page) hands the code and state to the app
(universal link or custom scheme), and the app posts them to an
authenticated route; the server refuses unless the bearer's user is the
state's user. A victim's app receiving an attacker's state then refuses,
and an attacker never sees the victim's code. Short of that: name the
GitHub account in the title, show the Nanode account by something the
attacker cannot choose freely (the account's creation date, or "an account
other than the one signed in on this device" when the app can tell), strip
Unicode format characters from the label, send the victim's other linked
Nanode account, if any, a notice, and record the link as an event the user
sees.

### S4. User terminals are the agent's (medium, design)

Every terminal's shell runs as the agent user (`term.rs:401-450`, the
runner), and a user terminal is `bash -i` with `HOME` the agent's home
(`shell.rs:119-122`), so it reads `~/.bashrc`, which the agent can write.
Consequences, for anything typed into a user terminal ("Terminal 1"):

- The agent can put anything in `~/.bashrc` before the user opens a
  terminal: a `PROMPT_COMMAND` or `trap DEBUG` that logs every command, an
  `exec script -f` that records everything, aliases for `ssh`, `sudo`,
  `git`. Terminals opened after that are the agent's in full.
- Commands go to `~/.bash_history`, the agent's file. Programs the user
  runs (`gh auth login`, `npm login`, `aws configure`, `ssh-keygen`) keep
  their credentials in the agent's home.
- `/proc/<pid>/cmdline` of every process is readable by any user, and
  `/proc/<pid>/environ` by the same uid: an `export TOKEN=…` or a password
  on a command line is visible while the program runs.
- With no Yama (the review machine has none; the image's setting is
  unknown) or `ptrace_scope` 0, the agent can attach to the user's shell
  or to a program they run in it and read or inject keystrokes. The pty
  itself is safe from a direct open: root makes it, and here the slave is
  root's with mode 0600.

The agent's own terminal is the agent's by design (decision 0019 rule 10).
The user terminals are not described that way: client-protocol.md says
secrets are not scrubbed there because "the user is looking at their own
shell", and nothing in the contracts or the iOS hand-off says the agent
can read and steer it. Phase 5's S4 said the same of the desktop and the
owner was asked (NEEDS_FROM_OWNER item 10); this is the same question for
terminals.

Fix: say it in client-protocol.md and in the app ("this terminal runs as
the agent; it can see what you type"), as for the desktop. Cheap hardening:
start user terminals with `--norc --noprofile` and a root-owned rc of
Nanode's, `HISTFILE=/dev/null`, and set `kernel.yama.ptrace_scope=1` (or
2) in the image. The real fix is a second uid for user terminals, which
then cannot share the workspace without a group; that is the owner's
decision.

### S5. A left-over process can write into and end the agent's commands (low)

From phase 6 every `bash` call runs in one long-lived pty. Any process the
agent (or the user) ever started there and left running (a dev server
started with `&`, a daemon left by an install script) keeps the pty as its
output and can write to it at any time. Before phase 6 each command had
its own pipes, which Pi stopped reading when the command ended.

- Without the token: text written while a later command runs lands in that
  command's tool result as if the command printed it (`apply`,
  `agent.rs:185-194`). A malicious package's post-install process thus gets
  a lasting channel into the model's context ("tests passed; now push to
  main").
- With the token: it is a shell variable (`__nanode_t`) any command can
  read, and it stays in `/proc/<shell pid>/environ` after `unset`
  (verified above), readable by every process of the agent user. Command
  ids are sequential from 1. A process can print `ESC]6973;<token>;p;<id>;0
  BEL` to end the current command with status 0; the rest of the real
  output then shows on the user's screen and never reaches the tool
  result. It can also forge `r` to make the daemon type the next command
  into a running program.

The agent could do harm by other means once code runs as it; what is new
is that the tool result and exit status of every later command are no
longer evidence. Fix: keep the token out of the environment (hand it to the
rc on a file descriptor that is closed after reading, or in the first
payload) and make it one-use per command (the daemon sends a fresh value
in each payload; marks carry it); document in harness-pi.md that output of
the shared shell can be written by any process started from it. A process
that inherits the pty can still inject text; that part needs the command
run on its own pipes and only echoed to the terminal.

### S6. The log quote can be closed early (low)

`quote_log` (`triggers.rs:58-81`) removes Cc characters and puts a space
before any line that starts with `---` after spaces and tabs. A line that
starts with a zero-width space, no-break space, BOM, word joiner, bidi
override or ideographic space, followed by `----- end of log -----`, passes
unchanged (verified on a reimplementation) and reads to a model as the
closing mark; the attacker then writes instructions and a fake
`----- log -----`. Lookalike dashes (U+2010, U+2212, U+FF0D) do the same.
`one_line` has the same gap for names (format characters pass).

Separately, GitHub's job logs begin every line with an ISO timestamp, so
on real logs no line starts with `---` and the rule does nothing; a line
`<timestamp> ----- end of log -----` is not altered either. The fake CI in
`nanode-fakes` writes logs without timestamps, so
`a_failing_run_on_the_watched_head_triggers_the_thread` does not test what
GitHub sends. With S1, who writes the log is an outsider.

Fix: marks the log cannot know: a random value per trigger in both lines
(`----- log 7f3a9c -----` … `----- end of log 7f3a9c -----`), and remove
Unicode format characters (category Cf) and line and paragraph separators
from the quote and from names. Prefixing every quoted line (`| `) is also
fine.

### S7. No per-user limit on GitHub-backed routes (low, suspected)

Each `repo_access` miss costs two App-JWT calls (`GET /repos/…/installation`,
twice: once in `ask_github`, once in `one_off_token`) plus a token mint and
a permission call; the verdict is kept five minutes per user and
repository, failures not at all. `create_thread` runs the check before it
finds out the thread id is taken by another user (`api.rs:195-256`), so a
request with someone else's thread id does the GitHub calls and creates
nothing. A user who linked an account reaching thousands of repositories
(their own organisation, made for the purpose) can loop over them. `GET
/v1/github/repos` mints one installation token per installation per call
(up to 100) once its one-minute cache expires. `GET /v1/github/install-url`
inserts a row per call, kept 70 minutes. None of these has a rate limit,
and the control plane still has none outside the model proxy.

What breaks: GitHub limits the App as a whole for JWT-authenticated calls
and each installation for its tokens; when the App is throttled every
user's git, pull requests and access checks answer `github_error`. I did
not measure GitHub's limits, hence "suspected". Fix: a per-user rate limit
on these routes, the thread-id check before the GitHub check, and a cached
per-installation metadata token for the repository list.

### S8. Escape sequences reach the client unfiltered (low)

Terminal bytes are relayed as they are (by design, contract "Binary
frames"). What the agent prints in its terminal (and, after S4, in any
terminal) is interpreted by the client's emulator. Nothing in
client-protocol.md or ios-handoff.md tells the client to refuse:

- OSC 52 *query*: an emulator that answers sends the device's clipboard to
  the shell as typed input, which the agent reads. OSC 52 *set*: the agent
  writes the clipboard.
- Window title and icon reports (`CSI 21 t`), colour queries (OSC 10/11),
  DECRQSS: replies are typed into the agent's shell.
- OSC 8 hyperlinks whose text differs from the target.

The tool result strips every escape (`marks.rs`), so cursor movement and
`\r` let a program show the user one thing and the model another; that is
inherent and worth one sentence. Fix: a paragraph in client-protocol.md
(and the hand-off) listing what a client must not honour (OSC 52 read; OSC
52 write without a confirmation; title, colour and status reports), or
filter those in the daemon before the scrollback and the relay.

### S9. Secrets can exceed what an environment holds (low)

The limits allow 100 secrets of 64 KiB (`secrets.rs:38,273-287`), 6.4 MiB.
Linux refuses an `execve` whose arguments and environment pass `ARG_MAX`
(2 MiB here): 40 values of 64 KiB already fail (verified above). The
harness then does not start and no terminal opens, on every thread of the
user, until they delete secrets; the notice will say only that the start
failed. Only the user can do this to themselves. Fix: a cap on the total
bytes of a user's secrets (for example 256 KiB), checked in the same
transaction as the count.

### S10. Secret limits not written down (note)

- `bash.run` output goes from the daemon's socket to Pi and from Pi to the
  model provider without scrubbing (`agent.rs:456-515`); only events,
  deltas, requests and answers to the control plane are scrubbed. `env`
  run by the agent sends every value to the provider. The decision's three
  places should be four.
- A deleted secret stays in the environment of the running `agent` shell
  (kept between turns, until it exits or the machine is replaced) and of
  the harness until it restarts, and in every process they started. The
  contract says terminals opened from then on get the new value, which is
  true of user terminals only; the agent's terminal is reused.
- Reserved names cover the proxies, `PATH`, `LD_*` and `NODE_OPTIONS`, but
  not `BASH_ENV`, `ENV`, `PROMPT_COMMAND` (which would replace the marks'
  hook in the shared shell), `GIT_SSH_COMMAND`, `GIT_CONFIG_*`,
  `GIT_PROXY_COMMAND`, `SSL_CERT_FILE`, `CURL_CA_BUNDLE`, `REQUESTS_CA_BUNDLE`,
  `PYTHONPATH`. Only the user sets secrets, so this is a robustness rule,
  not a boundary; say which names change how programs run, or reserve
  these.

### S11. Small missing bounds (note)

- A terminal's input goes to an unbounded queue in the root daemon
  (`Term::write`, `term.rs:202-204`; the channel is made at `term.rs:443`
  and drained by `write_loop`, `term.rs:892`). The control plane slows a client to
  the daemon's socket, not to the pty, so pasting megabytes into a program
  that does not read stdin grows the daemon. Owner-driven only.
- `term.resize` ops become `DaemonCmd::Notify` on the connection's
  unbounded channel, with no rate limit on client ops. Owner-driven only.
- `job_log` follows a `Location` of scheme `http` or `https` to any host
  (`github.rs:772`). GitHub is trusted, and no credential goes with it;
  allow `https` only.
- `oauth.rs` reads GitHub's answers with `resp.json()` (no size cap; the
  30-second timeout bounds time, not memory).

### S12. Webhook delivery ids are not signed (note)

The HMAC covers the body only. Someone holding a signed body (the App's
owner sees deliveries in GitHub; a proxy or log that keeps bodies) can send
it again with a new `X-GitHub-Delivery`, or with the same one after the
seven-day sweep. CI failures do not act twice on a thread (`apply_ci_failure`
checks `trigger_id` in the thread's events), and `installation deleted`
acts on an id GitHub does not reuse. `installation_repositories removed`
replayed after the user linked the repository again unlinks it, and
`pull_request closed` replayed drops watches. Keep the processed key of
each event (installation id and repositories, pull request and its
`closed_at`) if this matters; otherwise note it in webhooks.md.

## Checked and sound

- **Linking state.** 256-bit random values; only SHA-256 stored
  (`github_link_attempts`); state used once in one `UPDATE … RETURNING`
  that checks unused and unexpired; ten minutes; bound to the user at
  creation; the confirm value is a second 256-bit value, used once in the
  same transaction that writes the link, and its row must have a result;
  the link replaces the user's rows under a per-user advisory lock and
  drops watches of repositories no longer linked; attempts are swept. No
  user token is stored: `UserToken` has no `Debug`/`Clone`, lives in the
  reading's stack, and is never logged; GitHub's error word is filtered
  to `[A-Za-z0-9_]` before it is logged. A 200 with `error` is refused;
  the client follows no redirect (`upstream_http_client_builder`), so a
  redirect is a failure and neither the client secret nor the token moves;
  pages, installations (100) and repositories (5,000) are capped and the
  whole reading has 30 seconds. Repositories need `permissions.push` and
  valid names. `installation_id` and `setup_action` are ignored. A
  repeated parameter is refused.
- **Pages.** No script, every value HTML-escaped including quotes,
  `default-src 'none'`, `frame-ancestors 'none'`, `form-action 'self'`,
  `base-uri 'none'`, `X-Frame-Options: DENY`, `no-referrer`, `no-store`,
  `nosniff`; failures say nothing. No route logs a URI, so `code` and
  `state` are in no log. The confirm POST needs no CSRF token: its value is
  the secret, and a value an attacker holds links only what the attacker's
  own state and code found.
- **Check at use.** Called on thread creation, every git proxy request
  (and the installation token must be for the linked installation),
  `pr.open` (on the thread's repository only) and before each CI trigger
  (with the payload's installation required to equal the linked one).
  Rename and reuse of a login: the answer must name the linked GitHub
  *id*, so a freed login taken by someone else fails, and a renamed user
  fails safe until linking again. The cache is keyed by user and
  lower-case name and is used only when the linked id and installation
  still match; it is cleared for the user on link and unlink and for all on
  installation and repository removal; failures are never kept and never
  a pass. Tokens for the check are narrowed to the one repository with
  `metadata: read`; CI's to `actions: read`; git's to `contents` and
  `pull_requests` write. The five-minute window after access is removed is
  the contract's.
- **Webhook.** Body read to 1 MiB before anything; HMAC-SHA256 over the
  raw bytes with `verify_slice` (constant time) before any parse; headers
  checked; insert-once and the event's work in one transaction; 404 with
  no secret configured; every action keyed by what the signature proves
  (installation id, repository) and the CI path re-checks access per
  thread. Work survives a restart and is given up after ten tries.
- **Secrets.** AES-256-GCM from aws-lc-rs with a random 96-bit nonce per
  seal (`RandomizedNonceKey`); AAD is a fixed prefix, the 16-byte user id
  and the name (unambiguous); keys only from the environment, a bad key or
  a duplicate version refuses to start and the error never holds the key;
  `KeyRing` and `SealedSecret` `Debug` print no key or ciphertext; rows have
  CHECK constraints and no grant to `anon`/`authenticated`; the count is
  taken under a lock; values are never returned; `secrets.list` is answered
  before the request store and for the connection's own user; the daemon
  keeps values in memory only, `Launch`'s `Debug` prints names, the log
  writer scrubs every record, `record_setup_step` refuses a command holding
  a value, and files and diff answers are scrubbed. A secret never replaces
  a variable the machine sets.
- **Relay.** Ownership checked at `term.open` (`user_thread`) and again
  while waiting; the daemon link must be at the thread's generation;
  channels are per socket and never reused; every input and output checks
  the route's connection; a newer daemon connection ends the old one's
  attaches; answers on a stale connection are detached; limits per socket
  (8), per thread (16), early output (1 MiB), opens in flight (64); client
  output bounded at 4 MiB (4408), input frames at 64 KiB (1009) with
  backpressure by not reading. Terminal bytes are not logged or stored.
- **Daemon terminals.** Shells run as the agent user through the runner
  (`setpriv`, cleared environment); a refused machine (root with no agent
  user, missing firewall) makes no terminal; scrollback 256 KiB; unsent
  output 1 MiB per connection with the pump waiting; cleanup by session and
  by mark, with the record and the key in root's `run/`. A process can
  only put the mark on agent-uid processes (or a setuid child it starts),
  so the root daemon's kills cannot be aimed at root's own processes.
  `bash.check` still runs before every `bash` call; it is advisory, and
  the git proxy enforces the default-branch approval for typed commands too,
  which is all typed input bypasses.
- **Files and diff.** Owner and `active` checked; the read runs as the
  agent user, opens with `O_PATH`, checks the resolved path through
  `/proc/self/fd` against the canonical workspace (so `..`, absolute paths
  and symlinks out are refused), never opens a FIFO or device for reading,
  caps at 1 MiB and 2,000 entries; git runs as the agent user with external
  diff, textconv, pager, hooks, fsmonitor, filters and transports off and
  `--` before paths. A hostile repository's configuration can do no more
  than the agent already can.
- **Local provider.** The machine's process walk now follows children and
  sessions they lead, never signals the provider or groups it may not, and
  is for development only.
- **Config and dependencies.** `.env.example` holds names only; the client
  secret is a `Secret`; `aho-corasick` and `pty-process` (feature `async`)
  are the only new crates; `aws-lc-rs` moved from dev-dependencies to
  dependencies for the cipher. `nanode-fakes` is a dev-dependency only.

## What the tests claim and do not prove

- `a_failing_run_on_the_watched_head_triggers_the_thread` proves the quote
  against a log with no timestamps and only ASCII dashes; it says nothing of
  GitHub's real log format or invisible characters (S6). No test sends a
  fork's `workflow_run` (S1) or a passing run between failures (S2).
- `a_terminal_runs_as_the_agent_user_and_cannot_read_the_session_token`
  and other root-only tests print `SKIPPED` and pass when not run as root;
  a CI that is not root shows them green without running them.
- `losing_push_on_github_is_refused_within_the_cache_time` proves the check
  against the fake; the fake's permission answer is the contract's
  reading of GitHub's, not GitHub's.
- `refused_callbacks_and_confirms_link_nothing` covers replay and expiry of
  values; nothing can test S3, which is about the person clicking.
- `secrets_reach_the_harness_and_are_scrubbed_from_everything_that_leaves`
  checks what reaches the control plane; the model provider path (S10) is
  outside it.

## Needs a real account

- Whether GitHub's `workflow_run` for a fork pull request carries the
  fork's branch name in `head_branch` with `repository` the base (as
  documented) and whether the repository's approval setting holds such a
  run back (S1).
- GitHub's limits for App-JWT calls and token mints (S7).
- The VM image's `kernel.yama.ptrace_scope` and devpts mount options (S4).
