# iOS handoff

> Finished: the app was built from this. Sections 2 to 9 live on as
> [ios/client.md](../ios/client.md).

Written 2026-12-03, and revised after phase 6 and again after phase 7
(the last backend phase). For the engineer (or agent) who builds the
Nanode iOS app on a Mac.

Nanode is a mobile-first cloud coding agent. Each thread is an agent
working in its own cloud machine (a VM, or a container where the Daytona
account has no VMs: decision 0021); the user watches it, steers it and gets video
proof from a phone. The backend was built in a cloud container with no Mac
(decision 0001), so the app does not exist yet. Phase 2 ("iOS core") and
the app screens of phases 5 and 6 were skipped, and their exit tests are
the app's to pass. The `nanode` command-line client stands in for the
phone and speaks exactly the protocol the app will.

This document tells you what to build and what the backend expects of
you. It does not repeat the contracts; it points into them. Where this
document and a contract disagree, the contract wins, and you should
report the difference.

## Contents

1. [What exists and what does not](#1-what-exists-and-what-does-not)
2. [The contracts and how to use them](../ios/client.md#2-the-contracts-and-how-to-use-them)
3. [Sign-in and tokens](../ios/client.md#3-sign-in-and-tokens)
4. [The socket](../ios/client.md#4-the-socket)
5. [The local cache](../ios/client.md#5-the-local-cache)
6. [Screens](../ios/client.md#6-screens)
7. [Push](../ios/client.md#7-push)
8. [What the backend relies on the app to get right](../ios/client.md#8-what-the-backend-relies-on-the-app-to-get-right)
9. [Codes and what the app does with them](../ios/client.md#9-codes-and-what-the-app-does-with-them)
10. [Exit tests the app owns](#10-exit-tests-the-app-owns)
11. [Not verified on the backend side, and open questions](#11-not-verified-on-the-backend-side-and-open-questions)
12. [Gaps the app will hit](#12-gaps-the-app-will-hit)
13. [Differences found](#13-differences-found)

---

## 1. What exists and what does not

### The system

The phone talks only to the control plane: a JSON API over HTTPS and one
WebSocket. It never talks to a sandbox or a model provider. The one
exception is the desktop's live view, a URL the control plane hands out
and the sandbox vendor serves. Sign-in is Supabase Auth; the control
plane only verifies the resulting JWT.

| Part | State |
|---|---|
| Control plane (`crates/nanode-control`): HTTP API, client WebSocket, lifecycle, model proxy, git proxy, metering, budgets, push sender, artifacts, live view, terminal relay, secrets, GitHub linking, webhooks and CI triggers | Built. Every external vendor is a fake in every test so far. |
| In-machine daemon (`crates/nanode-daemon`), Pi harness, harness extension, terminals and the shared shell | Built; run as real programs against fakes. |
| Fakes (`crates/nanode-fakes`): model API, Supabase Auth, GitHub (with its linking pages, CI and signed webhooks), S3 storage, Apple push, Daytona | Built. Written from vendor documentation; each test that passes against them proves Nanode's side only. |
| Command-line client (`crates/nanode-cli`) | Built. Your working example of every call, phase 6 included: `nanode term` (`term.rs`), `secrets`, `github`, `files` and `diff` (`cli.rs`). |
| iOS app | Not started. |

Phases done: 0 (contracts), 1 (walking skeleton), 3 (sleep and capsule),
4 (many threads), 5 (screen). Their reports are in `docs/history/reports/`. Every
exit test passed **against fakes only**: no real Daytona, Supabase,
GitHub, Apple or model account has been used.

**Phase 6** (terminals, secrets, GitHub linking, webhooks and CI
triggers) is built, was reviewed for security and correctness, and the
fixes the reviews called for are joined (`docs/history/reports/phase-6/`: the
two reviews and `fix-decisions.md`). Its final verification run was in
progress when this revision was written; its report will be
`docs/history/reports/phase-6.md`. Like the rest, it has run against fakes only.
Two review findings changed what the app must do, and this document
follows them: GitHub linking now ends in the app (finding S3; section 6,
Settings), and a terminal emulator must refuse some escape sequences
(S8; section 6, Terminal).

### Running the backend locally

`scripts/setup.sh` is the one command (README, "Try it in one command"):
it checks what is installed, says how to install what is missing, and
then runs `scripts/dev-up.sh [port]`, which starts a whole Nanode on one
computer: every vendor fake, a throwaway Postgres, and a control plane
whose sandboxes are local processes (no isolation). Ctrl-C stops
everything. `scripts/setup.sh env` prints the settings below again from
another terminal. Everything listens on 127.0.0.1 only, the run
directory is private to the user who started it, and only the dev user
is allowed in (`NANODE_ALLOWED_USERS`): a second test user is refused
with `not_allowed`, which is also how to see that code.

Needs, from the script and the repository:

- Rust (`rust-toolchain.toml` pins 1.97.0), Postgres server binaries,
  `psql`, `curl`, `openssl`, git.
- Node 22.19 or later, and `(cd harness && npm ci --ignore-scripts)` once.
- For the desktop, live view and video (phase 5): Xvfb, openbox, x11vnc,
  noVNC, xdotool, xprop, ffmpeg and a Chromium on the same computer
  (`NANODE_LOCAL_CHROMIUM_BIN` names one that is not on `PATH`).

Environment it reads: `NANODE_MAX_SANDBOXES=n` (a service-wide machine
cap; 0, the default, means none) and `TMPDIR` (state goes under
`$TMPDIR/nanode-dev`). The port defaults to 8080. The control plane it
starts inherits the script's environment, so a setting the script does
not set itself, such as `NANODE_APP_LINK_URL` (section 6, Settings),
can be exported before running it; nobody has tried that yet.

**This stack has only ever run on Linux.** The local sandbox provider
uses Linux's `/proc` and `setsid` to pause and stop machines (on other
systems it compiles to weaker fallbacks), and the screen needs X11
programs. On a Mac, expect to run the backend in a Linux VM or container
and forward ports to the Mac, or try it natively and accept that pausing
and the screen may not work. Nobody has tried either yet.

What it does, in order: builds the binaries; makes a fresh database
(`nanode_dev`) every run; starts the fakes with one user and one
repository; starts the control plane with the local provider, a price for
local machines, the fakes' settings and a key for secrets; inserts the
dev user into `auth.users`; and links the dev user's GitHub account
through the real linking flow, driving `nanode github link` with the
fake GitHub user `acme` (admin of `acme/web`). It also writes
`$TMPDIR/nanode-dev/ci-fail`, which sends GitHub's signed webhook for a
failed CI run (section 10). Then it prints:

```text
export NANODE_URL=http://127.0.0.1:8080
export SUPABASE_URL=<the fake Supabase Auth, a random local port>
export SUPABASE_PUBLISHABLE_KEY=<generated at start>
export NANODE_CONFIG_DIR=<state dir>/client
target/debug/nanode login --email dev@example.test --password pw-dev
target/debug/nanode run --repo acme/web 'Hello'
```

and how to run the reaper by hand:

```text
curl -X POST -H "Authorization: Bearer <CRON_SHARED_SECRET>" http://127.0.0.1:8080/internal/cron/tick
```

What is faked, and what that means for the app:

| Vendor | Fake | For the app |
|---|---|---|
| Supabase Auth | `POST /auth/v1/token?grant_type=password` and `grant_type=refresh_token`, `GET /auth/v1/user`, `POST /auth/v1/logout`, the JWKS. Access tokens live 3600 seconds; refresh tokens are single use. **No `id_token` grant**: Sign in with Apple cannot be tried locally. | Sign in with the dev email and password in debug builds. |
| Model API | Answers only scripted prompts (below); anything else gets a fixed reply. | You drive the agent by writing scripts into your messages. |
| GitHub | Real git repositories in memory; `acme/web` with a README on `main`; the App's install and authorise pages; CI runs and signed webhooks to the control plane. A browser is "signed in to GitHub" only by the cookie `user_session=<session>` the script prints; the fake's sign-in page has no form. | Pull-request artifacts link to the fake's URL. Linking from a browser on the local stack needs that cookie (section 12). |
| S3 storage | Checks signatures, sizes and expiry. | Artifact downloads come from a local URL. |
| Apple push | Accepts pushes for the topic `dev.nanode.app`; delivers nothing to a real device or simulator. | Register with bundle id `dev.nanode.app` on this stack; test the app's handling with `xcrun simctl push` (section 7). |
| Sandbox | Local processes under `$TMPDIR/nanode-dev/sb`. Live-view URLs are `http://127.0.0.1:<port>/…`, bound to loopback. | The live view works only in a simulator on the same computer (or through port forwarding). |

Every run makes new users, keys and threads, and the fakes listen on
random ports bound to 127.0.0.1. So:

- Give debug builds a settings screen (or launch arguments) for
  `NANODE_URL`, `SUPABASE_URL` and the publishable key, and wipe the
  local cache when the server or the user changes (section 5).
- The simulator shares the Mac's network, so `127.0.0.1` works when the
  backend runs on the Mac. A physical phone cannot reach a loopback-bound
  fake. Debug builds need App Transport Security to allow local
  networking (plain `http`/`ws` to 127.0.0.1); release builds must not.

**Scripted prompts.** The fake model reads a script from the newest user
message that contains one, and answers model call *k* with step *k*
(`crates/nanode-fakes/src/anthropic.rs` documents the language). A script
starts with a line `[[nanode-fake-script` and ends with a line `]]`. Steps
are `1:`, `2:`, … Directives include `say:`, `think:`, `bash:`,
`tool: <name> <json>`, `slow: <ms>` (pause before each streamed delta) and
`chunk: <n>` (characters per delta). A message that streams slowly and
then runs a command for 30 seconds:

```text
Count for me.

[[nanode-fake-script
1:
  slow: 150
  chunk: 3
  say: One, two, three, four, five, six, seven, eight, nine, ten, eleven, twelve.
  bash: for i in $(seq 30); do echo line $i; sleep 1; done
2:
  say: Done counting.
]]
```

Useful tools to script: `request_approval {"kind": "other", "summary": "…"}`
(raises an approval), `record_screen {"action": "start"}` and
`{"action": "stop", "title": "…"}` (a video), `browser_open {"url": "…"}`.
`video_prompt` in `crates/nanode-e2e/tests/phase5.rs` is a complete
script that changes a web page and records a video of it.

**The command-line client as a companion.** Run `nanode` next to the app
with its own `NANODE_CONFIG_DIR` (it is another device of the same user).
`nanode --json watch <thread>` prints every server message as received;
`nanode events <thread> [--after n] [--before n] [--limit n]` reads the
stored log; `nanode approve <thread> <approval> [--deny]`,
`nanode live-view <thread>`, `nanode control <thread> user|agent`,
`nanode artifacts <thread>`, `nanode usage`, and
`nanode settings set idle_to_warm_secs 60` (the shortest allowed) cover
the rest. `nanode settings set max_active_threads 2` makes threads queue.
For phase 6: `nanode term <thread> [--terminal agent|u1|…]` (Ctrl-]
leaves the terminal running), `nanode secrets [set NAME | delete NAME]`
(the value is read from standard input), `nanode github link | repos |
unlink`, `nanode files <thread> [path]` and `nanode diff <thread>`.

---

## 10. Exit tests the app owns

Each is fake-only on the local stack until the owner's accounts arrive;
say so when you report.

### Phase 2: iOS core

The plan: sign-in, thread list, thread view, reconnect and resume, push.
**Done when cutting the network mid-stream leaves no gaps or duplicates
after reconnect.**

Demonstrate:

1. Start the stack, sign in from the simulator with the dev account
   through a relay (`socat … 8081 → 8080`, section 4).
2. Create a thread on `acme/web` with a slow script (section 1: deltas
   for several seconds, then a 30-second command).
3. While text is streaming, kill the relay. Keep it down until the turn
   ends (`nanode --json watch <thread>` against port 8080 shows the
   `turn.completed`). Start the relay again.
4. Check, and show in the recording:
   - The app reconnected and resubscribed with `after_seq` equal to its
     last applied `seq`.
   - Its stored events for the thread are exactly `GET /v1/threads/{id}/events`
     (or `nanode --json events <thread>`): `seq` 1…n with none missing and
     none twice, and the same `type`, `turn_id` and `data`. A debug-only
     "verify" action that does this comparison makes it easy to show.
   - Each item's final text equals its `item.completed` text.
5. Repeat with the cut during the replay of a resubscribe, and with the
   app killed and relaunched instead of a network cut (it must resume
   from its cache).
6. Push: register the device (on the local stack the fake accepts it),
   check with the server's logs or `nanode` that the right pushes would be
   sent, and test tap handling with `simctl push`. Put a thread on screen
   and check that no push is sent for it.

### Phase 5: the screen

The plan: **the agent changes a web UI and sends a video proving it; the
user takes control from the phone.** The backend half passed
(`the_agent_sends_a_video`, `the_user_takes_control` in
`crates/nanode-e2e/tests/phase5.rs`); the phone half is yours. Needs the
screen programs on the backend's computer (section 1).

1. Send the script from `video_prompt` in `phase5.rs` (adapt the port).
2. The `artifact.created` (video) appears in the thread; tapping it
   fetches a fresh URL and plays the video natively; a push of kind
   `artifact` would be sent (check as above).
3. Open Desktop: the live view shows the agent's browser. Take control:
   the warning appears first. Type into the page; check with
   `browser_snapshot` in a follow-up script, or `nanode`, that the text
   arrived, and that the agent's input tools were refused meanwhile.
4. Leave the screen: control returns to the agent (`desktop.state`
   shows `control: agent`) and the URL is gone from memory.

### Phase 6: terminal and connectors

The plan: **a failing CI run wakes a cold thread, which pushes a fix.**
The backend's half is `failing_ci_wakes_a_cold_thread` in
`crates/nanode-e2e/tests/phase6.rs` (with `a_terminal_is_shared` and
`a_secret_reaches_the_agent_only` beside it), run against fakes; read
the phase 6 report for its result once it lands. The app's part is
linking GitHub, the terminal, secrets and showing the CI trigger.

1. Linking: start the stack with `NANODE_APP_LINK_URL` exported as the
   address the app registered (section 1). From Settings, start linking;
   the session opens the fake's install page. The fake knows a browser
   only by its `user_session` cookie and has no sign-in form (section
   12), so on the local stack either give the simulator's browser that
   cookie, or open the same `url` with
   `curl -H 'Cookie: user_session=<session>'` on the Mac, follow the
   redirect to Nanode's page, and hand its "Open the Nanode app" address
   to the simulator with `xcrun simctl openurl booted '<address>'` while
   the app's linking is in progress (this exercises the system-browser
   path). Check: the app sends the code once, gets 204, and the
   repositories appear in the new-thread picker; the same address opened
   again after that, when no linking is in progress, does nothing; a
   mistyped code shows "start again". Real GitHub in a real
   `ASWebAuthenticationSession` needs the owner's GitHub App (section 11).
2. A CI trigger: have a thread on `acme/web` push a branch (a scripted
   prompt with a `bash:` step that commits and runs `git push`), let it
   go to sleep, then run `$TMPDIR/nanode-dev/ci-fail <branch>`. The
   thread wakes (restored if it was cold) with the `trigger.received`
   card (`source: github_ci`, the log not fetched on the fake); the turn
   it starts ends with a `turn_done` push. Send it four times with no
   message between: three triggers, then one `ci_trigger_limit` warning;
   a fifth shows nothing. A message from the user starts the count again.
3. Terminal: attach to the `agent` terminal while the agent runs a
   command and see its output; open a terminal of your own, type a
   command, read the answer; cut the network, reconnect, reattach, and
   see the scrollback once (the view was cleared); type into the `agent`
   terminal something the agent's next command sees (an `export`). Check
   the sentence about the agent seeing what is typed is on screen, and
   that `printf '\e]52;c;?\a'` typed into a terminal makes the emulator
   answer nothing.
4. Secrets: set one from Settings; it is never shown again; a terminal
   opened after has it; on the next wake the agent can use it; when the
   agent prints it, the thread shows `[redacted:NAME]` and the terminal
   shows the value.

---

## 11. Not verified on the backend side, and open questions

Nothing below has run against a real service. Expect surprises here
during app work, and report what you find.

- **Real Apple pushes.** Only a fake APNs, written from Apple's
  documentation, has ever received a push. Unverified: that the key signs
  a token Apple accepts for the app's bundle id; that a real device
  receives each kind; how Apple answers a burst to one device; the send
  rate and retry times (guesses). Needs the owner's key and bundle id
  (`NEEDS_FROM_OWNER.md`, item 9).
- **Real Supabase Auth.** Token checks have run only against a fake.
  Unverified: the hosted project's issuer and JWKS, Sign in with Apple
  through Supabase (the fake has no `id_token` grant), refresh token reuse
  behaviour, and a Supabase client library against either. The migrations
  have never been applied to a hosted project (item 7), so direct reads
  of tables under row-level security are untested too.
- **Long-lived sockets on the host.** The plan's open question: Railway's
  documentation says WebSockets have no duration limit, one guide reports
  a 15-minute cap. The app reconnects after any drop, so this matters only
  if drops are frequent; measure it once deployed.
- **The live view on Daytona.** That a signed preview URL reaches only the
  desktop's port, carries the WebSocket the VNC page needs, and that
  expiring a URL cuts an open connection (phase 5 report).
- **The app's pointer and keys on a real desktop.** The app drives the
  noVNC page by calling its objects (`UI.rfb.sendKey`, and for the
  pointer the private `_sendMouse` of noVNC 1.3.0). Those calls were run
  by hand in a browser against the dev image's desktop and landed
  exactly, and then the app itself drove a machine on the local stack
  from the simulator: a slide, click, right click, scroll and drag
  landed where the app drew them, and typed text arrived once and in
  order (decision 0024). The Ubuntu 24.04 sandbox image installs the
  same noVNC as the dev image (`1:1.3.0-2`), with the same private
  calls. Still unverified: the same on a phone (the trackpad's feel,
  the keyboard's real height and its one-time-code bar), and through a
  Daytona preview URL rather than a loopback one.
- **Real storage.** That a signed download honours the media type and
  attachment disposition and serves byte ranges (a video player that
  streams needs them; downloading first avoids the question).
- **Real GitHub.** Linking (the App's install and authorise pages, the
  exchange of GitHub's code, which repositories GitHub reports a user can
  push to), webhooks and their signatures, CI run payloads and job logs,
  and the access check at use have run only against a fake GitHub
  written from GitHub's documentation. Unverified too: that a GitHub page
  inside `ASWebAuthenticationSession` reaches Nanode's page and that the
  session completes on its "Open the Nanode app" link.
- **Terminals over a real network and on Daytona.** The relay and the
  shared shell have run between local processes only; how typing feels
  over a phone's network is unmeasured.
- **The local stack on macOS**, and with a physical phone (section 1).
- **A control-plane restart** forgets live views (they expire by
  themselves after 15 minutes), terminal attaches (the client attaches
  again) and any pushes waiting to be sent.

Open questions for the owner that affect the app:

1. **The app's bundle id and the Apple push key** (item 9). Until then
   pushes cannot be tested for real, and `APNS_TOPICS` must list the
   bundle id.
2. **The Apple provider in Supabase Auth** (item 14). Native Sign in with
   Apple needs the Apple provider enabled in the Supabase project with
   the app's bundle id. Also: should a release build offer email and
   password at all?
3. **The control plane's public address** (items 2 and 8: Railway, and
   on Daytona's lower tiers a `*.railway.app` address). The app's release
   configuration needs it, and GitHub's callback URL depends on it.
4. **A private desktop** (item 10). If the owner chooses a second user for
   the display, the warning in section 8 changes.
5. **Private user terminals** (item 15). If the owner chooses a second
   user for the user's own terminals, the sentence on the terminal screen
   changes for them (it stays for the agent's terminal).
6. **The app's link address.** The app team picks a custom scheme or a
   universal link for the GitHub link code (section 6, GitHub); the owner
   sets it as `NANODE_APP_LINK_URL`, and for a universal link serves the
   association file from a domain they control. Not on
   `NEEDS_FROM_OWNER.md` yet.
7. **Distribution**: development builds register as `sandbox`, TestFlight
   and App Store builds as `production`. App Store release is out of scope
   in the plan; say which builds the owner will run.
8. **The minimum iOS version**, which no document sets. It decides
   whether the GitHub link may use a universal link as the session's
   callback (iOS 17.4 or later).
9. **The GitHub App** (item 12), for linking against real GitHub.
10. **The secrets key** (item 13). Without it the secrets screen can only
    say secrets are not available.

---

## 12. Gaps the app will hit

Things the app needs that the backend does not provide today. None is
invented here as API; each is a request to the backend.

1. **No Sign in with Apple locally.** The fake Supabase Auth has no
   `id_token` grant, so the release sign-in path cannot be exercised on
   the local stack.
2. **No route lists a thread's artifacts or pending approvals.** The app
   derives both from the event log (the CLI's `nanode artifacts` reads
   every event page by page). A thread opened from the latest event, or
   whose cache was dropped, can miss an older pending approval or
   artifact unless the app pages the whole history. Row-level security
   would let the app read its own `approvals` and `artifacts` rows
   directly from Supabase (data-model.md, Tables), but that is not part of
   the client contract and nobody has done it.
3. **No way to wake a thread without sending it something.** Live view,
   files and diff need an `active` thread (409 `thread_not_active`), and
   only a message, a trigger or `term.open` wakes one. A user who wants
   to look at a sleeping thread's desktop or diff has to send a message
   or open a terminal first.
4. **The fake GitHub has no sign-in form.** It knows a browser only by
   its `user_session` cookie, so linking from a browser on the local
   stack needs that cookie (section 10 shows a way round with `curl` and
   `simctl openurl`). `scripts/dev-up.sh` links the dev user itself.
5. **Local live views are loopback-only `http`.** They work in a
   simulator on the backend's computer with a debug-only ATS exception;
   not on a phone.
6. **The fake push service delivers nothing**, and has no outside way to
   see what it received; test tap handling with `simctl push`.
7. **No paging of `GET /v1/threads` or `GET /v1/usage`** (phase 4 report,
   gap 9).
8. **No push or event says a push was dropped** (pushes are held in
   memory and rationed); the app must not rely on them for state.
9. **Account deletion shows no progress and cannot be undone.**
   `DELETE /v1/me` answers 202 and the rest happens in the background;
   no route says when it finished. Whether the sign-in user is deleted
   too depends on the server holding Supabase's secret key
   (`limits.deletes_sign_in`).
10. **The request limit is per server process and held in memory**: it
    starts again when the service restarts, and the socket's
    `rate_limited` error carries no wait time.
11. **Push alerts are fixed English text** with no localisation key, by
    the privacy rule that keeps thread content off the lock screen.
12. **Files cannot be downloaded or edited.** `GET …/files` gives at most
    the first 256 KiB of a text file and nothing of any other file; there
    is no write route.

---

## 13. Differences found

Where the documents, fixtures and code disagree. Last checked against the
contracts, the fixtures and the code on 2026-12-03, after phase 7. Nothing
here was changed; each is for the orchestrator to settle. This document
follows the code and `webhooks.md` where they differ from a contract
line.

The nine differences listed in the first version of this document were
all settled in the contracts and fixtures during phase 6 (settings are
written only through `PATCH /v1/me/settings`; close code 1011,
`thread_not_active` for desktop control, the bundle-id shape check, the
token leeway, one `open_items` entry per item, and `unavailable` as a
notice are in `client-protocol.md`; the CI trigger and push-default-branch
fixtures match `webhooks.md` and `events.md`).

The five differences listed after phase 6 were checked again after
phase 7. Four are settled in `client-protocol.md` (the `ci_trigger_limit`
row, `install-url` answering 503 when linking is not configured, a
listing's optional `truncated`, and `base` being git's empty-tree id for
a repository with no commit). One remains:

1. **Terminal ids in fixtures.** The `terminal.opened` and
   `terminal.closed` fixtures use ids such as `t_2`; the daemon names user
   terminals `u1`, `u2`, … (`daemon-protocol.md`, Terminals). Ids are
   opaque; no client difference.
