# iOS handoff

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
2. [The contracts and how to use them](#2-the-contracts-and-how-to-use-them)
3. [Sign-in and tokens](#3-sign-in-and-tokens)
4. [The socket](#4-the-socket)
5. [The local cache](#5-the-local-cache)
6. [Screens](#6-screens)
7. [Push](#7-push)
8. [What the backend relies on the app to get right](#8-what-the-backend-relies-on-the-app-to-get-right)
9. [Codes and what the app does with them](#9-codes-and-what-the-app-does-with-them)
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

## 2. The contracts and how to use them

Read these, in this order. They are the law; `crates/nanode-proto` is
their executable form, and its JSON fixtures are your test vectors.

| Document | Read |
|---|---|
| `docs/contracts/README.md` | All of it: conventions every message follows |
| `docs/contracts/client-protocol.md` | All of it: every route, op, close code and error code |
| `docs/contracts/events.md` | All of it: the event log, deltas and the delivery guarantees |
| `docs/contracts/data-model.md` | "Thread lifecycle" (the states), "Tables" (what a client may read directly), "Usage" (budgets) |
| `docs/contracts/webhooks.md` | "CI runs": what a CI trigger looks like in a thread |
| `docs/decisions/0018-screen-rules.md` | Rule 1 closely: what taking control of the desktop does not do |
| `docs/decisions/0019-connectors-rules.md` | Linking GitHub (rule 2: why it ends in the app), terminals (rules 9 to 11) and secrets (rule 12) |
| `docs/decisions/0002-durable-events-and-ephemeral-deltas.md` | Why there are two kinds of thing on the wire |
| `docs/history/reports/phase-6/review-security.md` | Findings S3, S4 and S8: why linking, the terminal screen and the terminal emulator are as section 6 says |

Fixtures, one JSON file per case:

- `crates/nanode-proto/fixtures/client/http/`: request and response bodies
  (`thread.json`, `me.json`, `push.payload__*.json`, `files.response__*.json`,
  `diff.response*.json`, `github.*.json`, `secrets.*.json`, …).
- `crates/nanode-proto/fixtures/client/ws/client/` and `…/ws/server/`:
  every op in each direction, including an unknown one
  (`zz_unknown.*.json`) your decoder must ignore.
- `crates/nanode-proto/fixtures/client/errors/`: one error body per code.
- `crates/nanode-proto/fixtures/events/`: one event per type and variant,
  including an unknown type (`zz_unknown.plan_updated.json`) and an
  unknown item kind.

Decode every fixture in your Swift unit tests. Rules from the contracts'
README that bite in Swift:

- **Forward compatibility.** Ignore unknown fields, unknown ops and unknown
  event types. An unknown value in an enumerated field must decode (keep
  the raw string) and fall back to a neutral rendering; never fail the
  whole message. Model every enum with an "unknown(String)" case.
- **Optional fields** are omitted, never `null`; treat `null` as absent.
- **Identifiers** are lower-case hyphenated UUIDs. `UUID().uuidString` in
  Swift is upper-case: lower-case it before you send it, and compare ids
  as `UUID` values, not strings. `item_id`, `terminal_id`, `req_id` and
  `client_msg_id` are opaque ASCII strings of 1 to 64 characters.
- **`seq`** is a signed 64-bit integer per thread, from 1, with no gaps.
- **Time** is RFC 3339 UTC with milliseconds (`2026-12-03T01:02:03.123Z`);
  configure your date parser for fractional seconds. Durations are
  integer milliseconds unless the field ends in `_secs`.
- **Money** is integer micro-dollars (`model_cost_usd_micros`, …). Use
  integers or `Decimal`, never `Double`.
- **Text offsets count Unicode scalar values**, not grapheme clusters and
  not UTF-16 units. Swift's `String.count` counts grapheme clusters and
  `NSString.length` counts UTF-16 units; both are wrong here. Use
  `text.unicodeScalars.count` and cut with `unicodeScalars` indices.
- **Size limits.** One JSON message is at most 1 MiB; a message `text` at
  most 128 KiB (bytes, UTF-8).

---

## 3. Sign-in and tokens

**What the control plane expects** (`client-protocol.md`, Authentication;
`crates/nanode-control/src/auth.rs`): every HTTP request carries
`Authorization: Bearer <access token>`, where the access token is a
Supabase Auth JWT. The control plane checks the signature (ES256 or RS256
by `kid` against the project's JWKS, or HS256 with a legacy shared secret
when one is configured), `exp` (with 30 seconds of leeway), `iss`
(`<SUPABASE_URL>/auth/v1` unless configured otherwise) and
`aud = authenticated`, and takes the user from `sub`. It never sees the
refresh token. A missing, invalid or expired token is 401 `unauthorized`
on HTTP and close code 4401 on the socket. The first request from a new
user creates their settings row; there is no sign-up route on the control
plane.

**A valid token is not enough.** The operator lists who may use their
Nanode (`NANODE_ALLOWED_USERS`; decision 0020). A signed-in user who is
not listed gets 403 `not_allowed` on every route and close code 4403 on
the socket, and so does every anonymous sign-in. Show "this account may
not use this server", offer sign out, and do not retry. On the local
stack the dev user is listed.

**The request limit.** A user's requests are limited as a whole: 20 a
second on average with bursts of 200, counting every HTTP request, the
socket upgrade and each JSON message sent on an open socket (terminal
input frames are binary and are not counted). One too many is 429
`rate_limited` with `Retry-After` in whole seconds on HTTP, and an
`error` op with `rate_limited` on the socket; nothing was done, so send
it again after that long. A request with no valid token is limited by
network address instead (5 a second, bursts of 50), so a loop that keeps
sending an expired token is cut off quickly: refresh first. An app that
pages a long history politely will not meet the limit; one that resends
on every keystroke can.

**What the app does:**

1. Sign in with Supabase Auth. In release builds: native Sign in with
   Apple, exchanging Apple's identity token with Supabase as Supabase's
   current documentation for native Apple sign-in describes (the plan's
   choice). In debug builds against the local stack: email and password
   (`dev@example.test` / `pw-dev`), because the fake has no `id_token`
   grant. The CLI does the password grant with plain HTTP
   (`crates/nanode-cli/src/session.rs`): `POST <SUPABASE_URL>/auth/v1/token?grant_type=password`
   with header `apikey: <publishable key>` and body `{email, password}`.
   A Supabase client library should work against the fake too; nobody
   has tried it.
2. **Keep the session in the Keychain** (the plan's Security section: "On
   the phone. Session tokens live in the Keychain."). Use an accessibility
   class that does not migrate to another device
   (`…AfterFirstUnlockThisDeviceOnly`), so a background reconnect can read
   it after the first unlock. If you use a Supabase client library, make
   sure its session storage is the Keychain.
3. **Refresh before expiry.** Refresh tokens are single use: write the new
   session to the Keychain before using its access token, or a crash
   between the two signs the user out. The CLI refreshes when fewer than
   60 seconds are left, and on the socket at the later of "a minute before
   expiry" and "half the remaining life". Serialise refreshes: two
   concurrent refreshes with one refresh token will fail one of them.
4. **On HTTP 401**, refresh once and retry the request once. A second 401
   means sign in again.
5. **On the socket**, send `{"op": "auth", "token": "<new access token>"}`
   after every refresh. The server answers `auth.ok` with `user_id` and
   the new token's `expires_at`. A token for another user, or an invalid
   one, closes the socket with 4401. A socket whose token expires with no
   fresh `auth` is closed with 4401 at the token's `exp`.
6. **On close 4401**, refresh, then reconnect at once (no backoff). The
   CLI gives up after three 4401s in a row and asks the user to sign in.
7. **Sign out:** `DELETE /v1/devices/{device_id}` (so pushes stop), then
   end the Supabase session (the CLI posts to
   `/auth/v1/logout?scope=local`), delete the Keychain items, close the
   socket and wipe the local cache.
8. **Delete account** (section 6, Settings): `DELETE /v1/me`, then the
   same clean-up as sign out without the device call.

The access token is a credential: never log it, never put it in a URL,
and never send it anywhere but the control plane and Supabase Auth (in
particular, not to the signed storage URLs of artifacts, which need no
header).

---

## 4. The socket

`GET /v1/ws?device_id=<device_id>` upgraded to a WebSocket, with the
`Authorization` header. One socket carries every open thread, the thread
list and every attached terminal. Text frames are JSON objects with an
`op`; binary frames carry terminal bytes (section 6, Terminal).

### device_id

Generate one UUID per install, once, and keep it in the Keychain with a
"this device only" accessibility class. It must never be restored onto a
second phone from a backup: a device has at most one socket, and a second
socket with the same `device_id` closes the first with 4409. The same id
is used for push registration (section 7).

### Opening

1. The upgrade always completes. A bad token closes with 4401; a missing
   or malformed `device_id` closes with 4400.
2. The server sends `ready`: `{protocol: 1, user_id, device_id, server_time}`.
   Wait for it before sending anything.
3. Send `presence`: `{state: "foreground", thread_id?}` with the thread on
   screen, or `{state: "background"}`. A socket counts as `background`
   until its first `presence`. Send it again whenever the app moves
   between foreground and background or the thread on screen changes.
   Presence decides pushes (section 7).
4. Re-read `GET /v1/threads` (thread patches are not numbered, so a
   reconnect must re-read the list).
5. Send one `subscribe` per thread you hold open:
   `{op: "subscribe", thread_id, after_seq}` with the last `seq` you
   applied, or without `after_seq` to start from the latest event.
6. For each subscribe the server sends `baseline` (`{thread_id, thread}`),
   then every missed event in order, then the live events that arrived
   meanwhile (minus any already sent), then `caught_up`:
   `{thread_id, seq, open_items, terminals, desktop}`. From then on events
   and deltas arrive live.
7. If more than 2000 events are missing, the server sends
   `{op: "resync", thread_id, last_seq}` instead of `baseline` and drops
   the subscription. Page through `GET /v1/threads/{id}/events` and
   subscribe again, or subscribe from the latest event.
8. Subscribing to a thread that does not exist, is another user's, or is
   being deleted answers `error` with `thread_not_found` and `ref` the
   thread id. A second `subscribe` for a thread already subscribed
   restarts its opening sequence.

`caught_up` is the snapshot at `seq`: `open_items` has one entry per item
that had started and not completed, `{item_id, kind, text, text_offset}`,
where `kind` is the delta kind and `text` is the tail the server holds
(the last 256 KiB for `text` and `reasoning`, the last 32 KiB for
`tool_output`), with `text_offset` the number of characters cut off
before it. `terminals` lists the open terminals
(`{terminal_id, title, owner, cols, rows}`) and `desktop` is
`{running, control}`.

### Events, deltas and how they relate

- An **event** (`{op: "event", event: {thread_id, seq, ts, type, turn_id?, data}}`)
  is durable, numbered and stored. Replay brings back every one.
- A **delta** (`{op: "delta", thread_id, item_id, kind, offset, text}`)
  streams text into an open item: `kind` is `text` (an `agent_message`),
  `reasoning`, or `tool_output` (a `tool_call`). It has no `seq` and is
  never stored. `offset` counts the characters (Unicode scalars) of that
  item and kind before this delta. Deltas are coalesced about every 50 ms
  and are best effort: they can be dropped, but are never reordered or
  duplicated within one connection, never sent for an item before its
  `item.started` or after its `item.completed`, and never sent for a
  thread before its `caught_up`.
- `item.completed` carries the whole item and **replaces** whatever text
  you accumulated. A client that missed every delta renders correctly from
  `item.completed` alone. So deltas are for liveliness; correctness comes
  from events.
- `thread.patch` (`{op: "thread.patch", thread}`) carries the whole
  `Thread`, for every thread the user owns, subscribed or not; this keeps
  the thread list current. Apply it only if its `rev` is higher than the
  one you hold (the same rule applies to `baseline.thread` and to
  `Thread`s from the HTTP API). `{op: "thread.patch", thread_id, rev, deleted: true}`
  is sent once when a deleted thread's rows are gone: remove the thread
  and its cache.

### The algorithm

Keep, per thread: `lastApplied` (the last `seq` applied, or none),
`phase` (`idle`, `subscribing`, `replaying`, `live`), the applied events,
the held text per open item and delta kind (`base`, the characters not
held before `text`, and `text`), and the set of completed item ids. The
CLI's `crates/nanode-cli/src/log.rs` is exactly this, pure and tested;
port its tests.

1. **On `subscribe` sent:** `phase = subscribing`; send `after_seq =
   lastApplied` (omit it when you have nothing for the thread).
2. **On `baseline`:** if `lastApplied` is none (you subscribed from the
   latest), set `lastApplied = baseline.thread.last_seq`. Apply the
   `Thread` by `rev`. `phase = replaying`.
3. **On `event`** with `seq = s`:
   - `s <= lastApplied`: a duplicate; drop it.
   - `s == lastApplied + 1`: apply it (store it, update derived state),
     `lastApplied = s`. Apply events of types you do not know too: store
     them and advance `lastApplied`, render nothing.
   - `s > lastApplied + 1` while `phase` is `subscribing` or `idle`: a
     leftover of the subscription you are replacing; drop it.
   - `s > lastApplied + 1` otherwise: a gap. Do not apply it; send
     `subscribe` again with `after_seq = lastApplied`.
4. **On `caught_up`:** if `caught_up.seq > lastApplied`, it is a gap:
   resubscribe as above. Otherwise, for each `open_items` entry whose item
   has not completed, set the held text to `{base: text_offset, text}`.
   Record `terminals` and `desktop`. `phase = live`.
5. **On `delta`:** ignore it unless `phase == live` and its item has not
   completed. Let `len = base + scalars(text)` for that item and kind.
   - `offset > len`: a gap; ignore it and wait for the next snapshot,
     repair delta or `item.completed`.
   - `offset < base`: replace the held text with `{base: offset, text: delta.text}`.
   - otherwise: cut the held text to `offset - base` scalars and append
     `delta.text` (an `offset` below `len` is a repair after the daemon
     reconnected; it rewinds).
   `item.started` never clears held text.
6. **On `item.completed`:** drop the held text for that item and mark it
   completed; render from the event.
7. **On `turn.completed`:** items of that turn with no `item.completed`
   will never get one (the control plane closes a turn itself when the
   daemon is lost, events.md guarantee 5). Render their held text, or
   their `item.started` title, as interrupted.
8. **On `resync`:** page `GET /v1/threads/{id}/events?after_seq=<lastApplied>&limit=2000`
   until you reach `last_seq`, applying each event by rule 3, then
   subscribe again. If the gap is too large to be worth fetching, drop the
   thread's cached events and subscribe without `after_seq` (section 5).
9. **On socket close:** `phase = idle` for every thread. Reconnect
   (below) and resubscribe each held thread from its `lastApplied`.

With these rules every durable event is applied exactly once and in
order, across any number of drops (events.md, guarantees 7, 8 and 10).

### Sending

| Op | Fields | Answer |
|---|---|---|
| `send` | `thread_id`, `client_msg_id`, `text`, `mode?` (`queue` default, or `steer`) | `ack {client_msg_id, thread_id, seq}`, or `error` with `ref` = the `client_msg_id` |
| `abort` | `thread_id` | none; the turn ends with `status: aborted`, `aborted_by: user`; `error` with `ref` = the thread id on failure |
| `approve` | `thread_id`, `approval_id`, `decision` (`approved`, `denied`) | none; `approval.resolved` follows, or `error` with `ref` = the `approval_id` |
| `unsubscribe` | `thread_id` | none |
| `ping` | `t?` (any JSON) | `pong` with the same `t` |
| `auth` | `token` | `auth.ok`, or close 4401 |
| `term.open`, `term.resize`, `term.detach` | section 6, Terminal | `term.attached` or `error` (`term.open`); none |

Every mutating op has an HTTP twin with the same idempotency. A message is
acknowledged only after its event is committed; if you got no `ack` (or
202), resend with the **same** `client_msg_id` and you get the original
`seq` back. `client_msg_id` must be unique per user across all threads
(reusing one in another thread is `invalid_request`). Use a fresh
lower-cased UUID per message, chosen when the user taps send and kept with
the message until acknowledged. A message to a sleeping thread is
acknowledged at once and wakes the thread; messages sent while it wakes
are delivered in order.

### Closing and reconnecting

| Code | Meaning | What the app does |
|---|---|---|
| 1000, 1001 | Normal (also used when the server's pings go unanswered) | Reconnect when the socket is next needed |
| 1009 | A frame too large (a terminal input frame over 64 KiB, or any frame over 1 MiB) | A bug in the app; reconnect |
| 1011 | The server could not set the connection up (for example the user's records on connect) | Reconnect with backoff |
| 1012 | Server restarting | Reconnect with backoff |
| 4400 | Missing or malformed `device_id` | A bug; do not retry unchanged |
| 4401 | Token missing, invalid or expired | Refresh the session, then reconnect at once |
| 4403 | The account is being deleted, or the user may not use this server | Treat as signed out: do not reconnect. Ask `GET /v1/me` once to tell which (`not_allowed` or `account_deleting`) |
| 4408 | Too slow to keep up (the server's per-socket queue, 4096 messages, filled, or more than 4 MiB of terminal output unsent) | Reconnect and resubscribe; reattach terminals |
| 4409 | Replaced by a newer socket with the same `device_id` | Do not reconnect from this socket |
| 4429 | Too many sockets for this user (20 in the code) | Back off |

Backoff: exponential from 0.5 seconds, doubling, capped at 15 seconds,
with jitter (the CLI subtracts up to half at random). Reset after a
socket reaches `ready`.

The server sends a WebSocket ping every 20 seconds and closes a socket
that misses two. Make sure your WebSocket library answers pings. To
detect a dead connection on your side, send the `ping` op every 20
seconds or so and treat 45 seconds without any message as a lost
connection (the CLI's limit): close it and reconnect.

**Lifecycle with the app.** The plan: when the app goes to the background
the socket closes, and pushes take over. Before the socket goes, send
`presence` with `state: "background"`, then close it normally. If you
skip the presence, the server may keep treating this device as looking at
the thread until it notices the dead socket (up to about a minute), and
suppress pushes meanwhile. On return to the foreground: reconnect, send
presence, re-read the thread list, resubscribe the open thread from its
`lastApplied`.

**Which threads to subscribe.** The thread list needs no subscriptions
(`thread.patch` covers it). Subscribe to the thread on screen, and
unsubscribe when the user leaves it, unless you want to keep a few
recently viewed threads warm.

### Testing it against the local backend

- Unit-test the pure state machine with the fixtures and with ports of
  the tests in `crates/nanode-cli/src/log.rs`
  (`events_apply_in_order_and_duplicates_are_dropped`,
  `an_event_out_of_order_is_a_gap_and_is_not_applied`,
  `a_next_event_from_the_old_subscription_still_applies`,
  `a_snapshot_ahead_of_the_log_is_a_gap`,
  `subscribing_from_the_latest_starts_at_the_baseline`,
  `a_delta_at_a_lower_offset_truncates_and_appends`,
  `offsets_count_characters_not_bytes`,
  `item_completed_replaces_and_later_deltas_are_ignored`,
  `a_snapshot_with_text_offset_sets_the_held_text`,
  `deltas_before_caught_up_are_ignored`,
  `a_stale_thread_patch_is_ignored`, and the rest of that file).
- End to end, cut the network for real. The backend's own test
  (`reconnect_misses_nothing` in `crates/nanode-e2e/tests/phase1.rs`)
  puts a TCP relay between client and server and cuts every connection
  without a close frame. Do the same: run a relay on the Mac (for example
  `socat TCP-LISTEN:8081,fork,reuseaddr TCP:127.0.0.1:8080`), point the
  app at port 8081, start a slow scripted turn (section 1), kill the relay
  mid-stream, wait for the turn to end (`nanode --json watch` on port
  8080 shows it), and start the relay again. Section 10 says what to
  check.

---

## 5. The local cache

The app opens from the cache and reads offline (the plan's "Realtime
behaviour"). Key everything by **server URL and `user_id`**: the local
stack makes new users every run, and two accounts must never share a
cache. Wipe it on sign-out.

| Store | Key | Holds | Notes |
|---|---|---|---|
| Threads | `thread_id` | The latest `Thread` JSON (highest `rev`), plus your own `lastApplied` and the lowest `seq` you hold | Keep the raw JSON so unknown fields survive |
| Events | `(thread_id, seq)` | `ts`, `type`, `turn_id`, `data` as received | Keep `data` verbatim. Hold one contiguous range per thread, `lowSeq…lastApplied`; page older ones on demand with `before_seq=lowSeq` |
| Derived views | `(thread_id, item_id)`, `approval_id`, `artifact_id`, input `seq` | Items, approvals and their resolution, artifacts, each input's fate | Rebuildable from events at any time; never the source of truth |
| Outbox | `client_msg_id` | `thread_id`, `text`, `mode`, and for a new thread the whole create body | Written when the user taps send; removed on `ack`, 202 or 201/200. Resent with the same id after any failure; this is what makes offline compose and lost answers safe |
| Account | `user_id` | `GET /v1/me` (settings, limits), `GET /v1/models`, last usage report, GitHub repository names | Refresh on open |
| Keychain | | The Supabase session, `device_id` | Never in the database or files |

**Never stored on the device:** deltas and streamed partial text (a
resubscribe brings a fresh snapshot), terminal bytes, live-view URLs,
artifact download URLs, secret values, GitHub install URLs and link
codes, and tokens outside the Keychain. The contracts say nothing about
caching file contents and diffs read from a thread; they are read fresh
from a running machine and can hold what redaction missed, so keeping
them in memory only is the safer choice.

**Opening instantly:** render the thread list and the open thread from the
cache; connect; re-read the list; subscribe with `after_seq = lastApplied`.
A thread you have nothing for: subscribe without `after_seq`, then page
backwards with `GET …/events?before_seq=` as the user scrolls. A page that
starts at `seq` 1 is the start of the history.

**Large gaps:** after a `resync`, or when a thread's `last_seq` is far
above your `lastApplied` (thousands of events), it can be cheaper to drop
the thread's cached events and start from the latest. Your contiguity
rule then starts again at the new `lowSeq`.

**Protection:** the cache holds conversations, code, and possibly secrets
the agent printed (redaction is best effort). Use iOS file protection (at
least "complete until first user authentication"), and consider excluding
it from backups since it can be rebuilt.

**Artifact bytes** may be kept in the Caches directory keyed by
`artifact_id`, for offline viewing, and deleted with the thread and when
`expires_at` passes. The URL that fetched them is never kept (section 8).

---

## 6. Screens

The plan's five screens. Each lists the routes and ops it uses, what it
must render, and the errors it must handle. All paths are under `/v1`;
every route needs the bearer token.

### Threads

Routes: `GET /v1/threads?include_archived=` (newest `last_activity_at`
first, no paging), `POST /v1/threads`, `PATCH /v1/threads/{id}`
(`title`, `archived`), `DELETE /v1/threads/{id}`, `thread.patch` on the
socket, `GET /v1/github/repos` (the repository picker) and
`GET /v1/models` for the new thread form.

Each row shows:

- **State.** `state` is one of `cold`, `waking`, `active`, `pausing`,
  `warm`, `archiving`, `failed`, `deleting`. The plan's three states map:
  `waking`, `active`, `pausing` are active; `warm`, `archiving` are warm;
  `cold`, `failed` are cold. Show `failed` distinctly: the next message
  retries it. Hide `deleting` threads. Show an unknown state as the last
  one you understood.
- **Waiting.** `waiting_for_slot: true` means the thread should be awake
  but has no machine yet (the user's `max_active_threads`, the service's
  limit, or the provider is full). Show it as waiting; it starts by
  itself. Its place in the queue is not promised.
- **Machine.** `pauses_at` (while `active` with no turn open) is when the
  machine pauses if nothing uses it first; `shuts_down_at` (while `warm`)
  is when the paused machine is destroyed and only the saved work kept.
  Both come with `rev`, so a `thread.patch` moves them.
- **Unread** when `last_seq > last_read_seq`.
- **Last activity** from `last_activity_at` (moves only when an input is
  accepted or the agent appends an event).
- **Cost so far**: `usage.model_cost_usd_micros + usage.sandbox_cost_usd_micros`.
  Storage has no cost field per thread.

New thread: `POST /v1/threads` with `id` (a lower-cased UUID the app
chooses), `repo?` (`{provider: "github", owner, name, base_branch?}`),
`model?`, `title?` and `message?` (`{client_msg_id, text, mode?}`). 201
with the `Thread` when created, 200 when that `id` already exists for this
user (so a retry is safe; the message is not sent twice). Show the thread
optimistically from the outbox. Errors: `repo_not_accessible` (400; the
repository is not one the user linked, or their GitHub account can no
longer push to it), `github_error` (502), `unknown_model` (400),
`thread_id_taken` (409; pick a new id), `invalid_request` (for example a
`client_msg_id` already used), `payload_too_large` (413).

Delete: `DELETE` answers 202 and the thread enters `deleting` (hide it);
`thread.patch` with `deleted: true` follows when it is gone. Archive:
`PATCH {archived: true}`; archived threads are left out of the list
unless `include_archived=true`.

### Thread

Routes and ops: `subscribe`/`unsubscribe`, `send`, `abort`, `approve`
(or their HTTP twins `POST …/messages`, `POST …/abort`,
`POST …/approvals/{approval_id}`), `POST …/pause` (pause the machine now;
409 `turn_open` while a turn runs: abort it first), `GET …/events`, `PUT …/read` with
`{seq}` (never moves backwards, so call it freely with the highest `seq`
on screen), `GET …/artifacts/{artifact_id}/url`, `GET …/usage`,
`GET …/files?path=` and `GET …/diff`.

Render the log, event by event (`events.md` has every field):

| Event | Render |
|---|---|
| `thread.created` | The header: title, repository and branch, model |
| `message.user` | The user's bubble. `mode: steer` gets a small mark. Its fate (below) decides whether it shows as queued |
| `trigger.received` | An input from outside, not from the user: show `summary` and `source` (`github_ci`, `schedule`, `webhook`, `recovery`), with `text` collapsed (it is the prompt the agent sees, and for CI it quotes a log). `ref` is free-form: show `run_url` as a link only if present, opened on an explicit tap. CI triggers: see "CI triggers" below |
| `turn.started` | A turn boundary; the turn is open until its `turn.completed` |
| `item.started` / `item.completed` | Items (below) |
| `input.consumed`, `input.cancelled` | Update the fate of the inputs they name |
| `turn.completed` | How the turn ended: `completed`; `aborted` with `aborted_by` (`user`, `max_turn`, `no_events`, `offline`); `failed` with `error.code` (section 9). Show `usage.model_cost_usd_micros` for the turn if you like |
| `approval.requested` / `approval.resolved` | The approval's question, then a line (below) |
| `git.pushed` | A line "pushed `ref` in `repo`", with `old_sha` and `new_sha` shortened (`new_sha` of forty zeros: the ref was deleted; `old_sha` of forty zeros: it was created). Written by the control plane from what it saw GitHub accept, not by the agent, so it is the trustworthy record of what left the machine. `approval_id?` links it to the approval that let a default-branch push through |
| `artifact.created` | The artifact (below) |
| `notice` | A line styled by `level` (`info`, `warning`, `error`) with `message`; codes in section 9 |
| `thread.state` | Update the header; optionally a quiet line with `reason` (`user_message`, `pending_input`, `idle`, `aged`, `trigger`, `capacity`, `capsule_stale`, `capsule_incomplete`, `deleted`, `error`, or a value you do not know) |
| `thread.restored` | A quiet line: restored on a new machine |
| `capsule.written`, `context.compacted` | Hidden, or a quiet line |
| `terminal.opened` / `terminal.closed` | Update the terminals list (Terminal screen) |
| `desktop.state` | Update the desktop indicator: `running`, `control` (`agent` or `user`) |
| anything else | Nothing, but it still advances `lastApplied` |

**Items** have `id`, `kind`, `title`:

- `agent_message`: `text`, streamed by `text` deltas.
- `reasoning`: `text` (a summary), streamed by `reasoning` deltas;
  collapse it.
- `tool_call`: `tool`, `channel` (`shell`, `files`, `browser`, `pixels`,
  `accessibility`, `nanode`, `other`), `input` (JSON), `status`
  (`running`, `ok`, `error`), `output` (`{text, truncated, total_bytes}`;
  the event keeps the first 8 KiB joined to the last 24 KiB when
  `truncated`), `exit_code?`, `terminal_id?` (offer "open in terminal":
  the agent's shell commands carry `agent`), `duration_ms` on completion.
  Output streams as `tool_output` deltas; render it monospaced.
- An unknown `kind`: a generic step showing `title`.

**An input's fate** (`events.md`, Conversation). An input is a
`message.user` or `trigger.received`, identified by its `seq`. It reached
exactly one of: started a turn (in `turn.started.input_seqs`), was taken
into a running turn or handled without one (`input.consumed.input_seq`),
or was dropped (`input.cancelled.input_seqs`, with `reason` `user`,
`max_turn`, `no_events`, `offline`, `turn_closed` or `refused`). Until one
of those arrives the input is queued: show it as "waiting for the agent",
or "will be delivered when the thread wakes" while the thread sleeps.

**Composer.** Sending is always allowed (a sleeping thread wakes). While a
turn is open, offer the two modes: `queue` (the default; taken in when the
agent would otherwise stop, in the same turn) and `steer` (taken in at
the next point the agent can accept it). Show an abort button while a
turn is open; abort is safe to repeat.

**Waking.** Show progress while the thread is `waking`, and say why it
waits when `waiting_for_slot` is true or a `provider_busy` notice
arrives. A message that has waited an hour for a provider with no room
fails the thread (`failed`); one a machine leaves untaken for 10 minutes
is cancelled (`input.cancelled`, `no_events`) with an `unavailable`
notice. Either way the next message tries again.

**Approvals.** `approval.requested` has `approval_id`, `kind`
(`push_default_branch`, `deploy`, `spend`, `other`), `summary`, `details`
(an object), `item_id?` and `expires_at?` (the server sets none today).
For `push_default_branch`, `details` is `{repo, ref, old_sha, new_sha}`:
show the repository, the branch and both commits (an `old_sha` of forty
zeros means the branch does not exist yet). Other kinds: show `summary`
and `details` as data. **Only `push_default_branch` is enforced**: the
control plane checks those four values against the push it then lets
through, once. Every other kind, and every `summary`, is the agent's own
text: the agent asks because it was told to, nothing stops one that does
not ask, and nothing checks what it wrote (`events.md`, Approvals;
decision 0020, rules 4 and 6). Label such a question as the agent's request
("The agent asks: …"), never as something Nanode verified, and do not
tell the user that denying a `deploy` or `spend` request prevents the
deploy or the spend. Until its `approval.resolved` arrives, show Approve
and Deny for its question. `approval.resolved` has `decision` (`approved`,
`denied`, `cancelled`) and `by` (`user`, `timeout`, `policy`, `daemon`,
`turn_closed`). Repeating the same decision is harmless (204); a
different decision, or any decision on one resolved otherwise, is 409
`approval_already_resolved`: show the resolution instead. Section 8 has
the rules.

Pending approvals come only from the log: an `approval.requested` with no
`approval.resolved`. A thread you opened from the latest event may have
one older than your cache (see Gaps).

**Artifacts.** `artifact.created` has `artifact_id`, `kind` (`video`,
`screenshot`, `file`, `diff`, `pull_request`, `preview`), `title`,
`mime?`, `bytes?`, `duration_ms?` (video), `url?`, `stored`, `expires_at?`.

- `stored: true`: bytes in Nanode's storage. Their `mime` is one of
  `video/mp4`, `image/png`, `image/jpeg`, `text/plain`,
  `application/octet-stream`, `application/zip`, `application/pdf`. Fetch
  `GET …/artifacts/{artifact_id}/url` (answers `{url, expires_at}`,
  signed, good for five minutes, never past the artifact's own expiry)
  each time the user opens it, download, and show it natively:

  | Kind or type | View |
  |---|---|
  | `video` (`video/mp4`, H.264) | A video player, with `duration_ms` shown before loading |
  | `screenshot` (`image/png`, `image/jpeg`) | An image view |
  | `file` or `diff` with `text/plain` | A text view; a diff view for `diff` |
  | `file` or `diff` with an image or video type | As above |
  | `application/pdf` | A native PDF view |
  | `application/zip`, `application/octet-stream` | Name, size and "Save to Files"; never opened |

  Videos record at most 5 minutes and 256 MiB. A video's bytes are kept
  30 days (`expires_at`); after that the event and title remain and the
  URL route answers 404 `artifact_not_found`: show "expired".
- `stored: false` with `url`: something that lives elsewhere. A
  `pull_request` comes from the control plane's own call to GitHub. Any
  other linked kind (`preview`) carries an `https` URL the agent chose.
  Show the title and the URL's host, and open it only when the user taps,
  in the system browser or a Safari view, never in an in-app web view
  that shares anything with the app.

**Usage.** The `Thread.usage` object (tokens, `model_calls`,
`model_cost_usd_micros`, `sandbox_secs`, `sandbox_cost_usd_micros`,
`stored_bytes`) arrives with every patch; `GET …/usage` gives the same
on demand.

**Files and diff.** Two read-only views of the thread's workspace, read
from its running machine (`client-protocol.md`, Files;
`daemon-protocol.md`, Files and diffs; `nanode files` and `nanode diff`
in `crates/nanode-cli/src/cli.rs` show a client).

- `GET …/files?path=<path>`: `path` is relative to the workspace (the
  folder that holds the thread's repositories); without it, the
  workspace itself. A directory answers `{entries: [{name, kind, bytes?}], truncated?}`:
  `kind` is `file`, `directory`, `symlink` or `other` (keep an unknown
  value and show it as `other`), `bytes` is absent for a directory, the
  entries are sorted by name and at most 2,000, and `truncated: true`
  (absent when false) says the directory has more. A file answers
  `{path, bytes, text?, truncated}`: `bytes` is the whole size, `text`
  is up to the first 256 KiB when the file is UTF-8 text and absent
  otherwise ("not a text file": offer nothing else, there is no download
  route), and `truncated` says `text` was cut. Tell the two apart by the
  presence of `entries`. A symbolic link is listed, not followed; a path
  that does not exist, or leaves the workspace by `..` or a link, is 404
  `path_not_found` (go up a directory).
- `GET …/diff`: `{repos: [{path, base, diff, truncated}]}`, one entry
  per git repository in the workspace (at most 64; an empty list when
  there is none). `diff` is a unified diff of the working tree, untracked
  files included, against `base` (the commit the work branched from;
  treat it as an opaque id to show shortened), cut to 1 MiB with
  `truncated: true`. Render it as a diff, monospaced, and say when it was
  cut.
- Both need an `active` thread: 409 `thread_not_active` otherwise ("the
  thread is asleep"; see section 12 on waking it). Neither wakes a
  thread or keeps it awake.
- **Time.** A file read is answered within about 10 seconds; a diff can
  take up to about a minute (the control plane waits 65 seconds for the
  machine, and the request is cut at 90). Give the diff request a
  timeout above 90 seconds (URLSession's default request timeout is 60)
  and show progress. When the machine does not answer in time the route
  is 503 `unavailable`: offer to try again.
- What the user's secrets would show in a file or a diff is replaced by
  `[redacted:<NAME>]`, best effort, as in events.

**CI triggers.** When a CI run fails on a branch the thread pushed, at
the commit it pushed, the control plane appends a `trigger.received`
with `source: github_ci` and wakes the thread, cold or not
(`webhooks.md`, CI runs). Show it in the timeline as an input that did
not come from the user: `summary` ("CI failed: <workflow> on <branch>")
as the line, `ref.run_url` as a link opened on an explicit tap, and
`text` collapsed. `text` is the prompt the agent receives, and quotes the
end of the failing job's log between two marked lines; it is written by
whatever ran in CI, so render it as plain monospaced text and never act
on it (section 8, item 8). Its fate and the turn it starts are rendered
like a message's. `trigger_id` is `github_ci:<run id>:<run attempt>`; a
thread gets the same one at most once. The trigger itself sends no push;
the turn it starts sends `turn_done` when it ends (section 7).

What does not wake the thread, so the app sees nothing: a passing run, a
run for an older commit, a run from a fork's pull request, a run started
by hand or by a schedule, and anything on an archived, `failed` or
deleted thread. After three
CI triggers on a branch with no message from the user between them, the
fourth failure appends one `notice` with `level: warning` and
`code: ci_trigger_limit`, and nothing wakes; later failures append
nothing at all. A passing run does not start the count again; only a
message from the user does. Show the notice as a warning line that says
the agent will not be woken for CI on that branch until the user sends a
message, and put the composer in reach. A user who wants the agent to
look again simply sends a message.

### Terminal

A real terminal in the thread's machine. The user can attach to the
terminal the agent's shell commands run in, watching them as they run
and typing into the same shell, or open terminals of their own
(`client-protocol.md`, `term.*` and Binary frames; decision 0019, rules
9 to 11). `crates/nanode-cli/src/term.rs` is a complete, tested client.

**The screen.** A list of the thread's terminals (the agent's first),
from `caught_up.terminals` and kept current by the `terminal.opened`
and `terminal.closed` events (`terminal_id`, `title`, `owner` `agent` or
`user`, `cols`, `rows`). Treat ids as opaque: today the agent's is
`agent` and the user's are `u1`, `u2`, …, never reused in a machine's
life. A button opens a new terminal; a `tool_call` with `terminal_id`
offers to open that one. There is no op that ends a terminal: the user
ends one by ending its shell (`exit`). Above the terminal, every time,
show words to this effect (the app's are these):

> Runs as the agent's user, so the agent sees what you type.

*Why:* every terminal's shell, the user's own included, runs as the
agent's user in the agent's home, so the agent can read what is typed
into any of them and change how its shell behaves (it owns the shell's
start-up files and history). The protocol requires a client to say so
where a terminal is opened (finding S4). Whether the user's terminals
should run as a second user is the owner's open choice (item 15 of
`NEEDS_FROM_OWNER.md`); until then the sentence is the only protection.
In the agent's terminal, also say that a program the user leaves running
there blocks the agent: its next command waits 10 seconds for the prompt
and then fails, telling the agent the user is using the terminal. The
app's words: "A program left running here blocks the agent's next
command."

*In the app* (decision 0037). On the machine's side the Terminal row shows
what the agent ran, from the log. Made larger with the machine on, or
opened by a command's "Open in terminal", it is the terminal: the
sentences above, the terminal, and a fixed key row (esc, tab, ctrl, the
arrows, `|` `/` `~` `-`, paste). It attaches only while it has the page.

**Opening.**

- `term.open {thread_id, terminal_id?, cols, rows, req_id}`, with a
  fresh `req_id` (1 to 64 ASCII characters; a lower-cased UUID will do).
  With `terminal_id` it attaches to that terminal; `agent` is the agent's
  (the daemon makes it if it does not exist yet). Without `terminal_id`
  it creates a new user terminal **each time**, so never resend a
  `term.open` without `terminal_id` to retry: after a lost answer,
  attach to the terminal that `terminal.opened` announced instead.
- Opening wakes a sleeping thread like a message. The answer comes when
  the thread is active, or `error` `unavailable` after 90 seconds; show
  progress meanwhile. On a thread that cannot run (`failed`, `deleting`,
  archived) it is refused at once with `thread_not_active`.
- The answer is `term.attached {req_id, thread_id, terminal_id, channel, cols, rows}`,
  always before any output for that channel, or `error` with `ref` the
  `req_id`. Channels are 16-bit numbers from 1, never reused on one
  socket, and gone with the socket.
- Errors: `terminal_not_found` (an unknown or ended `terminal_id`:
  refresh the list), `terminal_limit` (more than 8 channels on the
  socket, 16 attaches to the thread across sockets, or 8 user terminals
  in the machine: say so and offer to close one), `invalid_request`
  (a size out of range, a malformed op), `thread_not_active`,
  `thread_not_found`, `unavailable`.

**The wire.**

- Output arrives as binary frames: byte 0 is `2`, bytes 1–2 the channel
  (unsigned, big-endian), the rest raw bytes, at most 64 KiB per frame.
  Input goes as byte 0 `1`, the channel, the bytes: at most 64 KiB of
  bytes per frame (a larger one, or any frame over 1 MiB, closes the
  socket with 1009). A frame for a channel you do not hold is dropped.
  Output bytes are not guaranteed to be valid UTF-8 at frame boundaries:
  feed them to the emulator as bytes (the CLI keeps a split character
  whole, `Utf8Carry` in `term.rs`).
- Input faster than the machine takes it is slowed down, not refused:
  the server stops reading the socket for a moment, which delays
  everything else on that socket too. Send keystrokes as typed and pastes
  in pieces of at most 64 KiB.
- More than 4 MiB of output unsent to the phone closes the socket with
  4408: reconnect and reattach.
- `term.resize {channel, cols, rows}` on every size change and rotation;
  `cols` 2 to 500, `rows` 1 to 200 (else `invalid_request`). The last
  attach to resize wins, so a terminal watched from two devices takes
  the size of the one that resized last.
- `term.detach {channel}` when the view closes. The server answers it
  with `term.closed` without `exit_code`; do not reattach after a detach
  of your own.

**`term.closed {channel, exit_code?}`.** With `exit_code` the terminal's
shell exited and the terminal is gone: show the code and remove it from
the list (the `terminal.closed` event says the same). Without it only this
attach ended and the terminal may still be there: the thread went to
sleep, the connection to its machine was lost, or you detached. If the
user is still on the screen and did not detach, attach again with
`term.open` and the same `terminal_id`; `terminal_not_found` then means
it is gone. (A known rough edge, review finding C12: when the agent's
shell exits and a new one starts while the machine's connection drops,
an attach to the new `agent` terminal can end at once; attaching again
fixes it.) After a socket drop every channel is gone: reconnect and
reattach the terminals on screen.

**Scrollback.** On every attach the server first sends the terminal's
recent output (at most 256 KiB) as ordinary output frames, from the
start. Clear the emulator before every attach after the first, or the
user sees it twice (the CLI writes `ESC [H ESC [2J ESC [3J`).

**What the emulator must not honour.** Terminal bytes are written by
whatever runs in the machine, the agent included, and the server relays
them unchanged (finding S8). The emulator must:

- answer no query whose answer says something about the device or the
  user: no clipboard read by OSC 52, no window title or icon report, no
  colour report. Every answer would be typed into the agent's shell as
  if the user had typed it, where the agent reads it. Answers that only
  describe the terminal's own state (the cursor's position, the
  terminal's type and size) are fine, and full-screen programs wait for
  them;
- not write the device's clipboard (OSC 52 set) without the user
  agreeing each time;
- show a hyperlink's target (OSC 8) before opening it, and open it only
  on the user's tap, outside the app (section 8, item 8).

The agent's terminal also carries the shell's own marks (OSC 6973
sequences around each of the agent's commands); an emulator that ignores
OSC numbers it does not know shows nothing for them.

**Lifetime.** A terminal lives in the thread's machine. It survives the
thread going `warm` (its programs are frozen and carry on) and is gone,
with its scrollback, once the thread is restored on a new machine or
the machine's daemon restarts. Only an attached terminal that is
producing output or being typed into keeps the thread awake; an open
terminal nobody watches does not, and a watched, silent one does not
either, so a user reading a quiet terminal sees the thread go to sleep
after the idle time (the attach then ends without `exit_code`).

**Secrets and storage.** The user's secrets are in every terminal's
environment and appear unredacted there (it is the user's own shell).
Terminal bytes are never stored, on the server or on the phone (section
8, item 6).

### Desktop

Routes: `POST …/desktop/live-view`, `POST …/desktop/control` and
`POST …/desktop/keepalive`; the `desktop.state` event and
`caught_up.desktop`.

- `POST …/desktop/live-view` starts the desktop if needed and answers
  `{url, kind, expires_at}`. `kind` is `novnc_page` (an HTTPS page running
  a VNC viewer; both providers produce this) or `vnc_websocket` (a `wss`
  RFB URL for a native viewer; nothing produces it today). The URL lives
  15 minutes by default and at most an hour; ask for a new one before
  `expires_at`. It is revoked when the desktop stops or the thread leaves
  `active`. A thread has at most two live views (a third revokes the
  oldest); a user may ask six times a minute (429 `rate_limited` with
  `Retry-After` in seconds).
- Needs an `active` thread: 409 `thread_not_active` otherwise. A live view
  does not keep the machine awake: a watched thread left alone pauses,
  the desktop stops and the URL is revoked. The desktop does not start
  again by itself; ask for a live view again after the thread wakes.
  `desktop_unavailable` (409) means the provider cannot show a desktop,
  or the desktop stopped while the view was being made.
- `POST …/desktop/control` `{holder: "user" | "agent"}` (204). `user`
  needs an open live view of this thread (409 `desktop_unavailable`
  otherwise). While the user holds control, their mouse and keyboard
  reach the desktop and the agent's input tools are refused. Control
  returns to the agent by itself when the thread's last live view ends and
  whenever the desktop stops.
- **Show who holds control from `desktop.state` and `caught_up.desktop`,
  not from what you last asked for.**
- While the user holds control and the view is open, send
  `POST …/desktop/keepalive` (204) about once a minute: driving the
  desktop is use, so the machine stays awake. Stop when control goes back
  or the view closes. 409 `desktop_unavailable` when the user does not
  hold control; six a minute at most (429).
- Before taking control, show the warning in section 8. When the user
  leaves the screen, hand control back (`holder: "agent"`) and drop the
  URL.

*In the app* (decision 0024; the design is
[`specs/ios-machine-deck.md`](../history/specs/ios-machine-deck.md)). The live view
is the `novnc_page` in a locked web view that **never takes a touch**.
The app owns every touch and sends the page's noVNC object what it
decides to: view-only until `desktop.state` says the user holds control,
then pointer positions, buttons, wheel steps and keys.

- **One screen.** It is the same live page whether the user watches,
  controls or types (decision 0037). It stands behind the machine's first
  row and is asked for once that side has settled; until it is there, its
  last picture stands in, out of focus and kept in memory only. In control
  there is a trackpad and a key row under it, or the key row and the
  keyboard.
- **A camera.** The 1280 × 800 desktop is seen at a zoom the user
  chooses: near enough to read when watching opens, nearer after a tap
  and when control is taken. Pinch and drag move it, and in control it
  follows the pointer.
- **The pointer.** A slide on the trackpad moves it, a tap clicks, two
  fingers scroll, a hold then a slide drags, and two fingers tapped, or the
  Right click key, are a right click. A tap on the screen clicks where it lands. The app
  draws the pointer and a "You" tag itself: noVNC draws no cursor when
  it is driven this way.
- **Keys.** esc, tab, ctrl, ⌥, ⇧, return and the arrows are a fixed row;
  the system keyboard types straight into the machine through a field
  that is never shown and never holds text. ctrl, ⌥ and ⇧ hold for the
  next key.
- **The header says who is driving** (`desktop.state`, never what was
  last asked for), and Hand back is there while the user's input reaches
  the screen. Losing control, leaving the machine's side or the app going
  inactive drops the keyboard, releases a held button and stops any text
  still being sent.
- Run through the app against a real machine on the local stack
  (decision 0024): what the app sends lands on the machine where the app
  draws it. Not run on a phone or against Daytona: section 11.

### Settings

Routes: `GET /v1/me` (`{user_id, settings, limits}`),
`PATCH /v1/me/settings` (any subset; `notify` may hold only some flags),
`GET /v1/models`, `GET /v1/usage?from=&to=`, `PUT`/`DELETE /v1/devices/{device_id}`,
the secrets routes and the GitHub routes.

| Setting | Default | Range (else 400 `setting_out_of_range`) | UI |
|---|---|---|---|
| `idle_to_warm_secs` | 300 | 60 to 86400 | Idle timer: active to warm |
| `warm_to_cold_secs` | 259200 | 3600 to 2592000 | Idle timer: warm to cold |
| `max_active_threads` | 5 | 1 to `limits.max_active_threads` | Threads running at once |
| `max_turn_secs` | 7200 | 300 to 86400 | Longest turn |
| `thread_budget_usd_micros` | 0 | 0 or more; 0 is no budget | Per-thread budget |
| `monthly_budget_usd_micros` | 0 | 0 or more; 0 is no budget | Monthly budget |
| `default_model` | the server's | an `id` from `GET /v1/models` (else 400 `unknown_model`) | Model sheet (`ModelInfo`: name, description, efforts) |
| `notify` | all true | `{turn_done, needs_input, artifact}` | Notification choices |

- **Budgets** are checked before each model call. Over budget, the turn
  fails with `budget_exceeded` and the thread gets one `budget_exceeded`
  notice per budget period. Spend can pass a budget by the cost of the
  calls already in flight (at most four per thread). Storage cost counts
  toward the monthly budget only.
- **Usage**: `GET /v1/usage` sums between `from` (inclusive) and `to`
  (exclusive), RFC 3339; `from` after `to` is `invalid_request`. It
  answers `{total, threads: [{thread_id, title, usage}]}`; `total`
  includes deleted threads, so it can exceed the sum of `threads`.
  `stored_bytes` is always the amount stored now.
- **Connected accounts: GitHub** and **Secrets**: below.
- **Notifications**: the `notify` flags, plus the system permission.
- **Sign out**: section 3.
- **Delete account**: `DELETE /v1/me` (`client-protocol.md`, Deleting the
  account). Apple requires this of an app with sign-in. The steps:
  1. Read `limits.deletes_sign_in` from `GET /v1/me`. Tell the user what
     will be deleted (every thread, its machine and saved work, secrets,
     the GitHub link, devices, settings) and what will not: commits,
     branches and pull requests on GitHub, and Nanode's GitHub App there,
     which they remove themselves; what the model and sandbox providers
     keep by their own rules. When `deletes_sign_in` is false, also say
     that the sign-in itself remains and signing in again starts an empty
     account. There is no undo: ask for an explicit confirmation.
  2. **Refresh the session just before the call.** The token must have
     been issued in the last 5 minutes (its `iat`); an older one is 403
     `recent_sign_in_required` and nothing was done: refresh and call
     once more.
  3. On 202, sign out locally (Keychain, cache, socket). Do not call
     `DELETE /v1/devices/{device_id}` afterwards: the devices are already
     gone, and every other request now answers 409 `account_deleting`.
  4. From then on treat 409 `account_deleting` and close code 4403 as
     "signed out", on any device: a token issued before the deletion
     finished stays refused for as long as it lives. The deletion carries
     on in the background; there is no progress to show.

#### GitHub

`GET /v1/github/repos` answers
`{github_login?, installations: [{installation_id, account, repos: [{owner, name, default_branch}]}]}`;
`github_login` is absent when nothing is linked. These repositories are
the new-thread picker. One GitHub account per user; linking again
replaces the whole set. A repository the user can no longer push to is
refused within five minutes of losing access (`repo_not_accessible`), and
a repository given to them later appears only after they link again.
`GET /v1/github/repos` asks GitHub, so it can be slow or answer 502
`github_error`: keep the last answer in the account cache (section 5)
and show it while refreshing.

**Linking ends in the app.** The flow (`client-protocol.md`, Linking
GitHub; decision 0019, rules 1 and 2; `nanode github link` in
`crates/nanode-cli/src/cli.rs` is a working client):

1. The user taps "Link GitHub" (or "Add repositories"). The app calls
   `GET /v1/github/install-url` with the bearer token. It answers
   `{url, authorize_url, expires_at}`, both good for ten minutes. `url`
   installs Nanode's GitHub App or adds repositories to it;
   `authorize_url` is for a user whose repositories already have the App
   and who wants Nanode to read again which of them they can reach.
   Offer both, plainly worded. The URLs are credentials of this one
   linking: never log, store or share them.
2. The app opens the chosen URL in an `ASWebAuthenticationSession` (the
   recommended choice, reasons below) or, failing that, in the system
   browser. Never in a web view the app controls.
3. The user signs in to GitHub there and approves; GitHub sends the
   browser to Nanode's own page (`GET /v1/github/callback`), which reads
   as that GitHub user which repositories they can push to. Nothing is
   linked yet. The page names the GitHub account and the repositories and
   shows a **link code**, good for ten minutes, with the warning not to
   give it to anyone. When the service is configured with
   `NANODE_APP_LINK_URL`, the page also has a link, "Open the Nanode app",
   to `<that address>?code=<link code>` (`&code=` when the address already
   has a query).
4. The app receives the code (below) and sends
   `POST /v1/github/link {"code": "<link code>"}` with the bearer token.
   204 means linked: the user's GitHub account and repositories are now
   what the page listed. Then re-read `GET /v1/github/repos` and show the
   repositories.

*Why it ends in the app* (review finding S3): the address that starts
linking can be sent to someone else, and GitHub does not ask again for
an App a person has already authorised, so in the first design a victim
who opened an attacker's link and clicked once on a page on Nanode's own
address gave the attacker their repositories. Now the page only shows a
code, and the link is written only when a signed-in client sends that
code for the same Nanode user who asked for the install URL, so a
tricked person gets a code their own app is refused and the attacker
never sees.

**Why `ASWebAuthenticationSession`.** The final page is Nanode's and
must hand a code back to the app. The session returns the URL of the
page's "Open the Nanode app" link to the code that opened it, so the
link code can only land in the linking this app instance just started,
not in a general URL handler that anything on the phone can call; it is
a system browser the app cannot read or script, which GitHub's sign-in
requires (section 8, item 4); and by default it shares Safari's cookies,
so a user already signed in to GitHub there is not asked again. With a
custom scheme as the callback (for example `nanode://github-link`) this
works on the iOS versions the app is likely to target; an `https`
callback (a universal link) needs iOS 17.4 or later and an associated
domain, as Apple documents it (check Apple's current documentation; the
minimum iOS version is still open, section 11). The system browser also
works, but the code then comes back through the app's URL handler,
where the app must match it to a linking in progress itself, and the
user has to switch back to the app by hand.

**What the app team registers, and what the backend owner sets.** The
app team chooses the address: a custom URL scheme (registered in the
app's `Info.plist`, and given to the session as its callback scheme) or
a universal link (an associated domain with an `apple-app-site-association`
file on a domain the owner controls). They tell the backend owner, who
sets `NANODE_APP_LINK_URL` on the control plane to exactly that address
(`.env.example` shows `nanode://github-link` and
`https://app.example.com/github-link` as shapes; `javascript:`, `data:`,
`vbscript:`, `file:` and `blob:` are refused at start). Without it the
page only shows the code to copy, and the session does not complete by
itself.

**Accepting a code.**

- Take the code only from the callback of the session this linking
  started, or, for the system browser, from an incoming link that
  arrives while a linking this app started is in progress (within ten
  minutes of its `install-url`). An incoming link with a code when no
  linking is in progress is ignored: show nothing actionable and send
  nothing.
- When the service has no app address, or the session was closed after
  the page showed the code, the linking screen may offer a field "paste
  the code the GitHub page just showed you", only on that screen and only
  while its linking is in progress. Never offer a code field anywhere
  else, and never ask the user to type or paste a code someone sent them.
  *Why:* the server refuses a code made for another user's linking, but
  the page tells people never to hand a code over, and an app that
  accepts codes from links or messages teaches the habit the phishing
  depended on.
- Check the code's shape as the CLI does: letters, digits, `-` and `_`
  (today 43 characters; do not rely on the length). Read it from the
  `code` query item of the callback URL. Never log it or keep it after
  the `POST`.

**Limits and errors.**

| Route | Answer | The app |
|---|---|---|
| `GET /v1/github/install-url` | 429 `rate_limited` with `Retry-After`: at most 6 a minute per user | Wait; do not call it on screen load, only on the tap |
| `GET /v1/github/install-url` | 503 `unavailable`: linking is not configured on this server | Say GitHub linking is not available |
| `POST /v1/github/link` | 400 `invalid_request`, one message whatever the reason: the code is unknown, used, older than ten minutes, mistyped, or from another user's linking | "The code did not work; start linking again" |
| `GET /v1/github/repos` | 502 `github_error` | Show the cached list; retry later |
| The browser pages | "GitHub was not linked … start again from the Nanode app", or a page saying the account reaches more repositories than Nanode reads (narrow the App's installation) | The session ends without a callback when the user closes it: offer to start again |

`DELETE /v1/github/link` (204, also when nothing was linked) forgets the
user's GitHub account and repositories. Threads keep their history;
their next git or GitHub call is refused. Ask before unlinking, and
re-read `GET /v1/github/repos` after.

#### Secrets

A secret is a named value the user gives their agents, such as an API
key (`client-protocol.md`, Secrets; decision 0019, rule 12;
`nanode secrets` in `crates/nanode-cli/src/cli.rs`).

- `GET /v1/secrets` answers `{secrets: [{name, updated_at}]}`. **Values
  are never returned**, by any route; the list shows names and
  `updated_at` only.
- `PUT /v1/secrets/{name}` with `{"value": "…"}` sets one (204; it
  replaces a value of the same name). `DELETE /v1/secrets/{name}` removes
  one (204, also when it did not exist).
- `name` matches `[A-Z_][A-Z0-9_]{0,63}` and is not a reserved name: the
  list is in `client-protocol.md` (the `PUT /v1/secrets/{name}` row) and
  in `nanode_proto::client::is_reserved_secret_name`; check it in the app
  for a friendly message, and let the server's 400 `invalid_request` be
  the last word.
- Limits: a value is 1 byte to 64 KiB with no NUL byte (over 64 KiB is
  413 `payload_too_large`; empty or with a NUL is 400); a user has at most
  100 secrets, and their values together hold at most 256 KiB (400
  `invalid_request` past either). Show the counts in the screen.
- Without an encryption key on the server the three routes answer 503
  `unavailable`: say secrets are not available on this server.
- When it takes effect: a secret reaches every thread of the user. A
  running thread gets a new or changed value in terminals opened from then
  on, and in the agent when its machine next starts; a terminal already
  open keeps the values it started with. What the agent prints is
  scrubbed of the new value at once.

**Where a secret's value ends up** (decision 0019, rule 12): encrypted in
Nanode's database; in the control plane's memory while it hands the
secrets to a machine; in the environment of the agent's processes and of
every terminal; and, whenever the agent prints it, in what the model
provider is sent, since a tool's result goes to the model as the tool
gave it. In the thread's events and streamed text a value of 8
characters or more is replaced by `[redacted:<NAME>]`, best effort; in a
terminal it is not. The agent can read its own environment, so a secret
given to the agent is given to whatever the agent runs.

The settings screen should say so before the first secret is saved, in
words to this effect:

> Secrets are given to the agent in every one of your threads, as
> environment variables. The agent, and any program it runs, can read
> them. If the agent prints a secret, it is sent to the model provider
> with the rest of the conversation. Nanode hides secret values in the
> thread's history, but not in terminals.

Section 8, item 5 says how the app handles a value.

---

## 7. Push

**What the server sends** (`client-protocol.md`, Push notifications;
`crates/nanode-control/src/push.rs`):

- When a turn ends (`turn_done`), except a turn the user aborted; when an
  approval is requested (`needs_input`); when a `video` or `pull_request`
  artifact is created (`artifact`). Each gated by the user's `notify`
  flag.
- To each of the user's devices with a token, except a device whose own
  socket is open, whose last `presence` is `foreground`, and whose
  `thread_id` is the thread the push is about.
- The payload, with fixed alert text that never names the thread, a
  message, a file or a repository:

```json
{
  "aps": {
    "alert": { "title": "Nanode", "body": "A turn has ended." },
    "sound": "default",
    "thread-id": "<thread id>"
  },
  "thread_id": "<thread id>",
  "seq": 38,
  "kind": "turn_done"
}
```

  The other bodies are "An approval is waiting for you." (`needs_input`)
  and "A new pull request or video is ready." (`artifact`). Headers:
  `apns-push-type: alert`, priority 10, `apns-collapse-id`
  `<thread id>:<kind>` (a newer push of the same thread and kind replaces
  the older one on the device), expiration 24 hours.
- Pushes are rationed per user: one at a time in commit order, about one
  a second after a burst of five, at most 32 waiting (the oldest dropped
  beyond that), a waiting push replaced by a newer one of the same thread
  and kind, and all waiting pushes lost if the service restarts. Do not
  treat pushes as a complete record; the event log is.

**Registration.**

1. Ask for notification permission (alert and sound), then register for
   remote notifications.
2. On every launch, and after sign-in, send the token:
   `PUT /v1/devices/{device_id}` with
   `{apns_token: "<token as hex>", environment, bundle_id}` (204).
   `environment` is `sandbox` for development-signed builds and
   `production` for TestFlight and App Store builds; anything else is 400.
   `bundle_id` must be one the server is configured to push to
   (`APNS_TOPICS`; `dev.nanode.app` on the local stack); otherwise 400.
   A user has at most 10 devices with a token: an eleventh is 400
   `invalid_request` (re-registering an existing `device_id` always
   works). Registering a token removes it from any other device row.
3. On sign-out, `DELETE /v1/devices/{device_id}` (204 either way).

A token Apple reports as unregistered or not for the app's bundle id is
removed by the server; registering again on the next launch restores it.

**On tap.** Read `thread_id`, `seq` and `kind` (validate them; ignore
anything else in the payload). Open the thread from the cache, connect,
subscribe from your own `lastApplied` (not from the push's `seq`), and
scroll to `seq` once it is applied. For `needs_input`, the approval's
question is at that `seq`; the user decides there (section 8). If the thread is
gone, `thread_not_found`: show the list.

**Foreground.** The server already skips a push for the thread on screen
when your presence says so. Other pushes arrive while the app is in the
foreground: show them as a banner only if they are about a thread not on
screen, and update nothing from them (the socket carries the truth).

**Testing.** The local stack's push service is a fake that delivers
nothing. Test the app's side in the simulator with
`xcrun simctl push <device> <bundle id> payload.json`, using the JSON
above (the `Simulator Target Bundle` key can stand in for the bundle id
argument). Real delivery needs the owner's Apple key (section 11).

---

## 8. What the backend relies on the app to get right

These are requirements. The backend's security and correctness depend on
them; each has its reason.

1. **Warn before the user takes control of the desktop.** Before the
   first `POST …/desktop/control` with `holder: "user"` (and before the
   user types into the live view at all), show a plain warning: the agent
   can still see the screen and everything typed there, and the agent's
   browser keeps whatever the user signs in to. Taking control does not
   stop the agent; aborting the turn does. *Why:* the desktop is the
   agent's own (decision 0018, rule 1). Its shell can read the screen and
   act on it while the user "has control", and the browser profile
   belongs to the agent's machine. The protocol says a client must say so
   before the user types a password or signs in anywhere there. Whether a
   private desktop should exist is the owner's open choice (item 10 of
   `NEEDS_FROM_OWNER.md`); until then the warning is the only protection.

2. **Render artifacts by kind, natively; fetch the URL fresh; never store
   it.** A video player, an image view, a text or diff view, a PDF view;
   anything else is saved, not opened. Never load an artifact URL as a
   web page. Ask `GET …/artifacts/{id}/url` every time the user opens one
   and keep the URL only for that download. *Why:* the bytes are a file
   the agent wrote, pushed to the owner's phone (decision 0018, rule 6).
   The server limits them to media types no browser runs and serves them
   as attachments, but a web view on the storage origin would still be
   the wrong place to open untrusted content. The URL is a signed
   credential for five minutes; stored, it would outlive its purpose and
   could leak through backups or logs.

3. **The live-view URL is a credential.** Show it only in an in-app web
   view the app controls (or a native viewer for `vnc_websocket`). Never
   log it, never share it or hand it to another app (no share sheet, no
   copy, no "open in Safari"), never cache it, and drop it when the screen
   closes. Use a non-persistent website data store and refuse navigation
   away from the live-view page. Hand control back
   (`holder: "agent"`) when the user leaves the screen. *Why:* whoever
   holds the URL sees the desktop and can type into it while the user
   holds control (decision 0018, rule 2: the URL is the whole
   credential). Control left with a user who walked away leaves the agent
   without its input tools until the last view expires (rule 5).

4. **Link GitHub in a system web authentication session, and accept a
   link code only for a linking the app started.** Open `url` or
   `authorize_url` in `ASWebAuthenticationSession` (or the system
   browser), never in a web view the app can read or script. The app
   never sees GitHub credentials or GitHub's own codes; the only thing it
   receives is Nanode's link code, from the session's callback (or an
   incoming link while its own linking is in progress), and it sends that
   code once to `POST /v1/github/link`. Never accept a code when no
   linking is in progress, never offer a code field outside the linking
   screen, and never ask the user to type a code someone sent them
   (section 6, GitHub). *Why:* decision 0019, rules 1 and 2, and review
   finding S3. The link that starts linking can be sent to someone else,
   and GitHub does not ask again for an App already authorised; the link
   code, sent only by the signed-in app of the user who started, is what
   stops a tricked person from handing over their repositories. An app
   that took codes from anywhere would teach users to pass them around.
   The pages carry no script and cannot be framed, by design.

5. **Secrets are write-only.** Accept a value, send it once with
   `PUT /v1/secrets/{name}`, and forget it: never display it after entry,
   never cache it, never log it, never put it in the outbox or a crash
   report. Use a secure text field and exclude it from autocorrect and
   the clipboard history where the system allows. The list shows names
   and `updated_at` only. Say where the value goes before the first one
   is saved (section 6, Secrets). *Why:* decision 0019, rule 12: a
   secret's value is meant to exist in four places, none of them the
   phone (the database, encrypted; the control plane's memory; the
   agent's environment; what the model provider is sent when the agent
   prints it). A fifth on the phone is a leak waiting to happen.

6. **Terminal bytes live only as long as the session.** Do not write them
   to disk, the cache, logs or crash reports. On reattach the server
   replays the scrollback from the start, so clear the view first. *Why:*
   decision 0019, rule 9: a terminal shows whatever the user types and
   reads, secrets included (they are not redacted there), and nobody
   expects their shell to be kept. The clear is what keeps the view
   correct, since the replay is not incremental.

7. **Say that a terminal is the agent's, and do not let its bytes act on
   the phone.** Show, wherever a terminal is opened, that every terminal
   runs as the agent's user and the agent can see what is typed there.
   The terminal emulator answers no query about the device or the user
   (OSC 52 clipboard read, title and icon reports, colour reports; the
   cursor's position and the terminal's type and size are fine), writes
   the clipboard only with the user's agreement, and shows a hyperlink's
   target before opening it (section 6, Terminal). *Why:* review findings S4 and S8,
   `client-protocol.md`, Binary frames. The agent owns every terminal's
   shell, and the bytes are written by whatever runs in the machine: an
   emulator that answered a query would type the answer, a clipboard's
   contents included, into the agent's shell.

8. **Text from the agent, tools, CI and repositories is data.** Render it;
   never act on it. No link opens by itself; a tapped link shows its full
   URL or host first and opens outside the app. Markdown rendering must
   not load remote images or other resources automatically. Never infer
   an approval, a setting change or any other action from text (a message
   saying "approved", a deep link in agent output, a CI log). Do not
   register a URL scheme or universal link that performs an action
   without the user confirming it in the app; the one address that
   carries data in, the GitHub link code's, acts only as the end of a
   linking the user started in the app (item 4). *Why:* the sandbox runs
   untrusted code and reads untrusted pages and logs (plan, Security:
   "Text from repositories, web pages and tool output is data, not
   instructions"; decision 0019, rule 6). An automatic image load from an
   agent message is a way to send data out of the user's phone; an
   automatic action is a way to act as the user.

9. **Approvals are explicit taps on the approval itself.** Approve or deny
   only under the approval's question, on the thread's page, which shows
   what is being approved (for a push to the default branch: repository,
   branch, both commits), and send that question's `approval_id`. The two
   buttons are there only while the question is on the screen, once all of
   it has been, and take no tap before their words have stood for half a
   second: they stand where Stop was. No approval from a notification action,
   a lock-screen action, a bulk "approve all", or a typed message.
   *Why:* an approval of a push to a default branch is enforced: the git
   proxy lets the push through only against an approval with the same
   four values, once, so the decision must be the user's informed one.
   Approvals of other kinds are the agent's own request and are not
   enforced by anything (section 6, Approvals); the question must not
   look as if they were.

---

## 9. Codes and what the app does with them

Every `code` a client can meet (`client-protocol.md`, Codes). On HTTP
they come as `{"error": {"code", "message"}}` with the status shown; on
the socket the same code comes in an `error` op with `ref`. A code you do
not know: act on the HTTP status or close code alone. `message` is for
people; you may show it.

**API errors**

| Code | Status | The app |
|---|---|---|
| `invalid_request` | 400 | A bug, or input the user can fix (a secret name, too many secrets, a reused `client_msg_id`, a terminal size), or a GitHub link code that did not work (start linking again). Do not retry unchanged |
| `setting_out_of_range` | 400 | Show the range (section 6) |
| `unknown_model` | 400 | Re-read `GET /v1/models` |
| `repo_not_accessible` | 400 | The repository is not linked, or the user's GitHub account can no longer push to it: offer to link GitHub again |
| `unauthorized` | 401 | Refresh once and retry; else sign in |
| `not_allowed` | 403 | The operator has not listed this user: say so, offer sign out, do not retry |
| `recent_sign_in_required` | 403 | Only from `DELETE /v1/me`: refresh the session and call once more |
| `thread_not_found` | 404 | Remove the thread locally (also answers a malformed thread id in a path) |
| `approval_not_found` | 404 | Remove the question's buttons |
| `artifact_not_found` | 404 | "Expired or unavailable" |
| `terminal_not_found` | 404 | `term.open` named a terminal that does not exist or has ended: refresh the terminals list |
| `path_not_found` | 404 | Go up a directory |
| `not_found` | 404 | No such route: a server older than the app |
| `thread_id_taken` | 409 | New thread: choose a new id and retry |
| `approval_already_resolved` | 409 | Show the resolution from the log |
| `thread_not_active` | 409 | Files, diff, live view, desktop control: say the thread is asleep (see Gaps). `term.open`: the thread cannot run (`failed`, `deleting`, archived) |
| `thread_deleting` | 409 | Hide the thread |
| `account_deleting` | 409 | The account is being or was deleted: treat as signed out (section 6, Settings) |
| `terminal_limit` | 409 | Too many channels on the socket (8), attaches to the thread (16) or user terminals in the machine (8): say so; offer to close one |
| `desktop_unavailable` | 409 | Explain; for control, open a live view first |
| `payload_too_large` | 413 | Message over 128 KiB, or secret over 64 KiB |
| `rate_limited` | 429 | Wait `Retry-After` seconds, then send the same call again (the general limit, section 3; live views and `install-url`: 6 a minute each). On the socket it comes as an `error` op with no `Retry-After`: wait a second |
| `internal` | 500 | Retry later |
| `github_error` | 502 | GitHub did not answer as expected (thread creation, `GET /v1/github/repos`): retry later |
| `unavailable` | 503 | Retry with backoff. Also: secrets or GitHub linking not configured on the server (say so, do not retry); files or diff when the machine did not answer in time; `term.open` when the thread did not become active within 90 seconds |

**`turn.completed.error.code`** (status `failed`, or `rate_limited`
after retries): `daemon_lost` (the machine was gone for 120 seconds or did
not stop after an abort), `daemon_restarted`, `harness_crashed`,
`proxy_unauthorized`, `budget_exceeded` (link to the budget settings),
`rate_limited`, `overloaded`, `model_error`. Show `error.message`; the
user can send a message to carry on.

**`notice.code`**, shown with its `level` and `message`:

| Code | Meaning for the user |
|---|---|
| `budget_exceeded` | A budget is spent; link to Settings |
| `model_retry`, `model_retry_exhausted` | A model call is being retried / gave up; may be collapsed |
| `extension_error`, `extension_notify` | From Nanode's harness extension |
| `input_handled` | The agent handled an input without a turn |
| `input_refused` | The agent refused an input |
| `harness_restarted` | The agent was restarted after it died |
| `model_unchanged` | The agent could not switch to the new model and kept the one it had |
| `harness_unavailable` | The agent is not running in this machine; `message` says why |
| `setup_step_failed` | A setup step failed after a restore |
| `files_not_restored` | Files deliberately not restored (such as `.env`), named in `message` |
| `restored_older_capsule` | Restored from an older save; recent work was lost |
| `capsule_incomplete` | The latest save could not carry everything; the machine is kept |
| `capsule_failing` | Work could not be saved; retrying |
| `ci_trigger_limit` | CI failed a fourth time on a branch since the user's last message; the agent will not be woken for CI on that branch until the user sends a message (a passing run does not change that). Sent once; later failures are silent |
| `provider_busy` | No machine is free; the thread waits and starts by itself |
| `unavailable` | The thread could not run (for example its machine left a message untaken); the next message tries again |
| `agent_runs_as_root` | Local development only |
| anything else | By `level` |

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
