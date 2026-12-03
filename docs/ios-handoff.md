# iOS handoff

Written 2026-12-03, on the `phase-6-terminal-and-connectors` branch. For
the engineer (or agent) who builds the Nanode iOS app on a Mac.

Nanode is a mobile-first cloud coding agent. Each thread is an agent
working in its own cloud VM; the user watches it, steers it and gets video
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
| Control plane (`crates/nanode-control`): HTTP API, client WebSocket, lifecycle, model proxy, git proxy, metering, budgets, push sender, artifacts, live view | Built. Every external vendor is a fake in every test so far. |
| In-VM daemon (`crates/nanode-daemon`), Pi harness, harness extension | Built; run as real programs against fakes. |
| Fakes (`crates/nanode-fakes`): model API, Supabase Auth, GitHub, S3 storage, Apple push, Daytona | Built. Written from vendor documentation; each test that passes against them proves Nanode's side only. |
| Command-line client (`crates/nanode-cli`) | Built. Your working example of every call through phase 5. |
| iOS app | Not started. |
| Phase 6: terminals, secrets, GitHub linking, webhooks and CI triggers | **In progress** on this branch. The contracts are final; the code is being written now. See below. |

Phases done: 0 (contracts), 1 (walking skeleton), 3 (sleep and capsule),
4 (many threads), 5 (screen). Their reports are in `docs/reports/`. Every
exit test passed **against fakes only**: no real Daytona, Supabase,
GitHub, Apple or model account has been used.

**Phase 6 on this branch today.** The contracts in `docs/contracts/` and
the message shapes in `crates/nanode-proto` are final, but the server does
not serve them yet:

- `term.open`, `term.resize` and `term.detach` answer `error` with
  `invalid_request` ("Terminals are not available yet.") and binary
  frames are ignored (`client_ws.rs`).
- `GET /v1/threads/{id}/files`, `GET /v1/threads/{id}/diff`, the
  `/v1/secrets` routes and the `/v1/github/*` routes are not routed: they
  answer 404 `not_found`.
- Creating a thread on a repository uses the phase 1 check (the user's
  record links them to the GitHub App installation of the repository's
  owner), which `scripts/dev-up.sh` seeds for the dev user on `acme`.

Build the phase 6 screens from the contracts and check them when the
phase 6 report lands in `docs/reports/phase-6.md`.

### Running the backend locally

`scripts/dev-up.sh [port]` starts a whole Nanode on one computer: every
vendor fake, a throwaway Postgres, and a control plane whose sandboxes are
local processes (no isolation). Ctrl-C stops everything.

Needs, from the script and the repository:

- Rust (`rust-toolchain.toml` pins 1.97.0), Postgres server binaries,
  `psql`, `curl`, git.
- Node 22.19 or later, and `(cd harness && npm ci --ignore-scripts)` once.
- For the desktop, live view and video (phase 5): Xvfb, openbox, x11vnc,
  noVNC, xdotool, xprop, ffmpeg and a Chromium on the same computer
  (`NANODE_LOCAL_CHROMIUM_BIN` names one that is not on `PATH`).

Environment it reads: `NANODE_MAX_SANDBOXES=n` (a service-wide machine
cap; 0, the default, means none) and `TMPDIR` (state goes under
`$TMPDIR/nanode-dev`). The port defaults to 8080.

**This stack has only ever run on Linux.** The local sandbox provider
uses Linux's `/proc` and `setsid` to pause and stop machines (on other
systems it compiles to weaker fallbacks), and the screen needs X11
programs. On a Mac, expect to run the backend in a Linux VM or container
and forward ports to the Mac, or try it natively and accept that pausing
and the screen may not work. Nobody has tried either yet.

What it does, in order: builds the binaries; makes a fresh database
(`nanode_dev`) every run; starts the fakes with one user and one
repository; starts the control plane with the local provider, a price for
local machines, and the fakes' settings; inserts the dev user into
`auth.users` and links them to the fake GitHub App's installation on
`acme`. Then it prints:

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
| GitHub | Real git repositories in memory; `acme/web` with a README on `main`. | Pull-request artifacts link to the fake's URL. |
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
| `docs/decisions/0019-connectors-rules.md` | Linking GitHub, terminals and secrets |
| `docs/decisions/0002-durable-events-and-ephemeral-deltas.md` | Why there are two kinds of thing on the wire |

Fixtures, one JSON file per case:

- `crates/nanode-proto/fixtures/client/http/`: request and response bodies
  (`thread.json`, `me.json`, `push.payload__*.json`, …).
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

The access token is a credential: never log it, never put it in a URL,
and never send it anywhere but the control plane and Supabase Auth (in
particular, not to the signed storage URLs of artifacts, which need no
header).

---

## 4. The socket

`GET /v1/ws?device_id=<device_id>` upgraded to a WebSocket, with the
`Authorization` header. One socket carries every open thread, the thread
list and every attached terminal. Text frames are JSON objects with an
`op`; binary frames carry terminal bytes (phase 6).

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
| `term.open`, `term.resize`, `term.detach` | section 6, Terminal | phase 6 |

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
| 1009 | A frame too large (terminal input over 64 KiB) | A bug in the app; reconnect |
| 1012 | Server restarting | Reconnect with backoff |
| 4400 | Missing or malformed `device_id` | A bug; do not retry unchanged |
| 4401 | Token missing, invalid or expired | Refresh the session, then reconnect at once |
| 4408 | Too slow to keep up (the server's per-socket queue, 4096 messages, filled) | Reconnect and resubscribe |
| 4409 | Replaced by a newer socket with the same `device_id` | Do not reconnect from this socket |
| 4429 | Too many sockets for this user (20 in the code) | Back off |

The code also closes with 1011 when it cannot set up the user on connect
(see Differences); treat it like 1012.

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
artifact download URLs, secret values, and tokens outside the Keychain.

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
socket, `GET /v1/github/repos` (phase 6) and `GET /v1/models` for the new
thread form.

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
repository is not linked), `github_error` (502), `unknown_model` (400),
`thread_id_taken` (409; pick a new id), `invalid_request` (for example a
`client_msg_id` already used), `payload_too_large` (413).

Delete: `DELETE` answers 202 and the thread enters `deleting` (hide it);
`thread.patch` with `deleted: true` follows when it is gone. Archive:
`PATCH {archived: true}`; archived threads are left out of the list
unless `include_archived=true`.

### Thread

Routes and ops: `subscribe`/`unsubscribe`, `send`, `abort`, `approve`
(or their HTTP twins `POST …/messages`, `POST …/abort`,
`POST …/approvals/{approval_id}`), `GET …/events`, `PUT …/read` with
`{seq}` (never moves backwards, so call it freely with the highest `seq`
on screen), `GET …/artifacts/{artifact_id}/url`, `GET …/usage`, and in
phase 6 `GET …/files?path=` and `GET …/diff`.

Render the log, event by event (`events.md` has every field):

| Event | Render |
|---|---|
| `thread.created` | The header: title, repository and branch, model |
| `message.user` | The user's bubble. `mode: steer` gets a small mark. Its fate (below) decides whether it shows as queued |
| `trigger.received` | An input from outside, not from the user: show `summary` and `source` (`github_ci`, `schedule`, `webhook`, `recovery`), with `text` collapsed (it is the prompt the agent sees, and for CI it quotes a log). `ref` is free-form: show `run_url` as a link only if present, opened on an explicit tap |
| `turn.started` | A turn boundary; the turn is open until its `turn.completed` |
| `item.started` / `item.completed` | Items (below) |
| `input.consumed`, `input.cancelled` | Update the fate of the inputs they name |
| `turn.completed` | How the turn ended: `completed`; `aborted` with `aborted_by` (`user`, `max_turn`, `no_events`, `offline`); `failed` with `error.code` (section 9). Show `usage.model_cost_usd_micros` for the turn if you like |
| `approval.requested` / `approval.resolved` | The approval card (below) |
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
  `truncated`), `exit_code?`, `terminal_id?` (offer "open in terminal" in
  phase 6), `duration_ms` on completion. Output streams as `tool_output`
  deltas; render it monospaced.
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
and `details` as data. Until its `approval.resolved` arrives, show Approve
and Deny on the card. `approval.resolved` has `decision` (`approved`,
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

**Files and diff** (phase 6). `GET …/files?path=` answers a directory
(`{entries: [{name, kind, bytes?}]}`, `kind` one of `file`, `directory`,
`symlink`, `other`) or a file (`{path, bytes, text?, truncated}`; no
`text` for a file that is not text). `GET …/diff` answers
`{repos: [{path, base, diff, truncated}]}`. Both need an `active` thread
(409 `thread_not_active`; a missing path is 404 `path_not_found`).

### Terminal (phase 6, in progress)

A real terminal attached to the same session the agent uses. Ops:

- `term.open` `{thread_id, terminal_id?, cols, rows, req_id}`. With
  `terminal_id: "agent"` it attaches to the terminal the agent's shell
  commands run in (decision 0019, rule 10: the user can watch it and type
  into it, and a program left running there blocks the agent). Without
  `terminal_id` it creates a new user terminal each time. Opening wakes a
  sleeping thread: the answer comes when the thread is active, or
  `unavailable` after 90 seconds. On a thread that cannot run (`failed`,
  `deleting`, archived) it is refused at once.
- Answer: `term.attached {req_id, thread_id, terminal_id, channel, cols, rows}`,
  always before any output for that channel. Channels start at 1 and are
  never reused on one socket; they do not survive the socket.
- Output arrives as binary frames: byte 0 is `2`, bytes 1–2 the channel
  (big-endian), the rest raw bytes. Input goes as byte 0 `1`, the channel,
  the bytes; at most 64 KiB per frame (a larger one closes the socket with
  1009). A frame for a channel you do not hold is dropped. Feed output to
  a terminal emulator as bytes; it is not guaranteed to be valid UTF-8 at
  frame boundaries.
- `term.resize {channel, cols, rows}` on every size change; `cols` 2 to
  500, `rows` 1 to 200 (else `invalid_request`).
- `term.detach {channel}` when the view closes.
- `term.closed {channel, exit_code?}`: with `exit_code` the shell ended
  and the terminal is gone. Without it only the attach ended (the thread
  slept, the machine's connection dropped, or you detached): attach again
  with `term.open` and the same `terminal_id`.
- **On every attach the server first sends the scrollback** (up to
  256 KiB) as ordinary output, from the start. Clear the view before
  reattaching, or the user sees it twice.
- Limits: 8 attached channels per socket, 16 per thread across sockets,
  8 user terminals per thread; one more is 409 `terminal_limit`. An
  unknown `terminal_id` is `terminal_not_found`.
- The list of terminals comes from `caught_up.terminals` and the
  `terminal.opened` / `terminal.closed` events (`owner` `agent` or
  `user`).
- A terminal survives the thread going `warm` (frozen) and is gone, with
  its scrollback, when the thread is restored on a new machine. Only an
  attached terminal producing output or being typed into keeps the thread
  awake.
- Secrets appear in terminals unredacted (it is the user's own shell).
  Terminal bytes are never stored, on the server or on the phone.

### Desktop

Routes: `POST …/desktop/live-view` and `POST …/desktop/control`; the
`desktop.state` event and `caught_up.desktop`.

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
- Before taking control, show the warning in section 8. When the user
  leaves the screen, hand control back (`holder: "agent"`) and drop the
  URL.

### Settings

Routes: `GET /v1/me` (`{user_id, settings, limits}`),
`PATCH /v1/me/settings` (any subset; `notify` may hold only some flags),
`GET /v1/models`, `GET /v1/usage?from=&to=`, `PUT`/`DELETE /v1/devices/{device_id}`,
and in phase 6 the secrets and GitHub routes.

| Setting | Default | Range (else 400 `setting_out_of_range`) | UI |
|---|---|---|---|
| `idle_to_warm_secs` | 600 | 60 to 86400 | Idle timer: active to warm |
| `warm_to_cold_secs` | 259200 | 3600 to 2592000 | Idle timer: warm to cold |
| `max_active_threads` | 5 | 1 to `limits.max_active_threads` | Threads running at once |
| `max_turn_secs` | 7200 | 300 to 86400 | Longest turn |
| `thread_budget_usd_micros` | 0 | 0 or more; 0 is no budget | Per-thread budget |
| `monthly_budget_usd_micros` | 0 | 0 or more; 0 is no budget | Monthly budget |
| `default_model` | the server's | an `id` from `GET /v1/models` (else 400 `unknown_model`) | Model picker (`{id, name}`) |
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
- **Connected accounts: GitHub** (phase 6). `GET /v1/github/repos`
  answers `{github_login?, installations: [{installation_id, account, repos: [{owner, name, default_branch}]}]}`;
  `github_login` is absent when nothing is linked. These repositories are
  the new-thread picker. Linking: `GET /v1/github/install-url` answers
  `{url, authorize_url, expires_at}`, both good for ten minutes. Open
  `url` to install the App or add repositories, `authorize_url` to let
  Nanode read again which repositories the user can reach. Open it in a
  system web authentication session (section 8). It ends on the
  control plane's confirmation page, which the user must confirm; then
  close the session and re-read `GET /v1/github/repos`. One GitHub account
  per user; linking again replaces the set. `DELETE /v1/github/link`
  forgets it (threads keep their history; their next git call is
  refused). A repository the user can no longer push to is refused within
  five minutes (`repo_not_accessible`).
- **Secrets** (phase 6). `GET /v1/secrets` answers
  `{secrets: [{name, updated_at}]}`; values are never returned.
  `PUT /v1/secrets/{name}` with `{value}` (1 byte to 64 KiB, no NUL) sets
  one; `DELETE` removes one. `name` matches `[A-Z_][A-Z0-9_]{0,63}` and is
  not `PATH`, `HOME`, `USER`, `SHELL`, `TERM` or anything starting
  `NANODE_`, `PI_` or `LD_` (else `invalid_request`); at most 100. A
  secret reaches every thread of the user: terminals opened from then on,
  and the agent when its machine next starts. In events and streamed text
  a value of 8 characters or more is replaced by `[redacted:<NAME>]`.
  Without an encryption key on the server the routes answer 503
  `unavailable`: say secrets are not available.
- **Notifications**: the `notify` flags, plus the system permission.
- **Sign out**: section 3.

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
scroll to `seq` once it is applied. For `needs_input`, the approval card
is at that `seq`; the user decides there (section 8). If the thread is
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

4. **Link GitHub in a system web authentication session.** Open `url` or
   `authorize_url` in `ASWebAuthenticationSession` (or the system
   browser), never in a web view the app can read or script. The app
   never sees GitHub credentials or codes. The control plane's
   confirmation page, which names the Nanode account, the GitHub account
   and the repositories, must be shown to the user and confirmed by them;
   never skip it, auto-submit it or script it. *Why:* decision 0019,
   rules 1 and 2. The link that starts linking can be sent to someone
   else; GitHub does not ask again for an App already authorised, so the
   page is the only moment a tricked user sees what they are handing
   over. An app that clicked it would remove the protection. The pages
   carry no script and cannot be framed, by design.

5. **Secrets are write-only.** Accept a value, send it once with
   `PUT /v1/secrets/{name}`, and forget it: never display it after entry,
   never cache it, never log it, never put it in the outbox or a crash
   report. Use a secure text field and exclude it from autocorrect and
   the clipboard history where the system allows. The list shows names
   and `updated_at` only. *Why:* decision 0019, rule 12: a secret's value
   is meant to exist in three places, all on the server side. A fourth on
   the phone is a leak waiting to happen.

6. **Terminal bytes live only as long as the session.** Do not write them
   to disk, the cache, logs or crash reports. On reattach the server
   replays the scrollback from the start, so clear the view first. *Why:*
   decision 0019, rule 9: a terminal shows whatever the user types and
   reads, secrets included (they are not redacted there), and nobody
   expects their shell to be kept. The clear is what keeps the view
   correct, since the replay is not incremental.

7. **Text from the agent, tools, CI and repositories is data.** Render it;
   never act on it. No link opens by itself; a tapped link shows its full
   URL or host first and opens outside the app. Markdown rendering must
   not load remote images or other resources automatically. Never infer
   an approval, a setting change or any other action from text (a message
   saying "approved", a deep link in agent output, a CI log). Do not
   register a URL scheme or universal link that performs an action
   without the user confirming it in the app. *Why:* the sandbox runs
   untrusted code and reads untrusted pages and logs (plan, Security:
   "Text from repositories, web pages and tool output is data, not
   instructions"; decision 0019, rule 6). An automatic image load from an
   agent message is a way to send data out of the user's phone; an
   automatic action is a way to act as the user.

8. **Approvals are explicit taps on the approval itself.** Approve or deny
   only from the approval card, which shows what is being approved (for a
   push to the default branch: repository, branch, both commits), and
   send that card's `approval_id`. No approval from a notification action,
   a lock-screen action, a bulk "approve all", or a typed message.
   *Why:* approvals are how pushing to a default branch, deploying and
   spending money stay under the user's control (plan, Security). The git
   proxy lets a push through only against an approval with the same four
   values, once; the decision must be the user's informed one.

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
| `invalid_request` | 400 | A bug, or input the user can fix (a secret name, a reused `client_msg_id`). Do not retry unchanged |
| `setting_out_of_range` | 400 | Show the range (section 6) |
| `unknown_model` | 400 | Re-read `GET /v1/models` |
| `repo_not_accessible` | 400 | Offer to link GitHub again |
| `unauthorized` | 401 | Refresh once and retry; else sign in |
| `thread_not_found` | 404 | Remove the thread locally (also answers a malformed thread id in a path) |
| `approval_not_found` | 404 | Remove the card's buttons |
| `artifact_not_found` | 404 | "Expired or unavailable" |
| `terminal_not_found` | 404 | Refresh the terminals list |
| `path_not_found` | 404 | Go up a directory |
| `not_found` | 404 | No such route: a server older than the app (phase 6 routes today) |
| `thread_id_taken` | 409 | New thread: choose a new id and retry |
| `approval_already_resolved` | 409 | Show the resolution from the log |
| `thread_not_active` | 409 | Files, diff, live view, desktop control: say the thread is asleep (see Gaps) |
| `thread_deleting` | 409 | Hide the thread |
| `terminal_limit` | 409 | Say how many terminals are open; offer to close one |
| `desktop_unavailable` | 409 | Explain; for control, open a live view first |
| `payload_too_large` | 413 | Message over 128 KiB, or secret over 64 KiB |
| `rate_limited` | 429 | Wait `Retry-After` seconds |
| `internal` | 500 | Retry later |
| `github_error` | 502 | Retry later |
| `unavailable` | 503 | Retry with backoff (secrets: not configured) |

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
| `harness_unavailable` | The agent is not running in this machine; `message` says why |
| `setup_step_failed` | A setup step failed after a restore |
| `files_not_restored` | Files deliberately not restored (such as `.env`), named in `message` |
| `restored_older_capsule` | Restored from an older save; recent work was lost |
| `capsule_incomplete` | The latest save could not carry everything; the machine is kept |
| `capsule_failing` | Work could not be saved; retrying |
| `ci_trigger_limit` | CI failed again; the agent will not be woken for that branch until the user sends a message or a run passes |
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

### Phase 6: terminal and connectors (in progress)

The plan: **a failing CI run wakes a cold thread, which pushes a fix.**
The backend test is `failing_ci_wakes_a_cold_thread`
(`docs/specs/p6-overview.md`); the app's part is the terminal, linking
GitHub, secrets and showing the CI trigger. When the phase 6 report
lands:

1. Link GitHub from Settings through the system authentication session
   against the fake, confirm on the server's page, and see the
   repositories in the new-thread picker.
2. Show a CI trigger: the `trigger.received` card (`source: github_ci`)
   on a thread that was cold, the thread waking, the agent's fix and the
   push. How to make the fake report a failed run from outside a test is
   not settled yet; read the phase 6 report.
3. Terminal (`a_terminal_is_shared` is the backend's version): attach to
   the `agent` terminal while the agent runs a command and see its
   output; open a terminal of your own, type a command, read the answer;
   cut the network, reconnect, reattach, and see the scrollback once (the
   view was cleared); type into the `agent` terminal something the
   agent's next command sees.
4. Secrets (`a_secret_reaches_the_agent_only`): set one from Settings; it
   is never shown again; on the next wake the agent can use it; when the
   agent prints it, the thread shows `[redacted:NAME]`.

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
- **Real storage.** That a signed download honours the media type and
  attachment disposition and serves byte ranges (a video player that
  streams needs them; downloading first avoids the question).
- **The local stack on macOS**, and with a physical phone (section 1).
- **A control-plane restart** forgets live views (they expire by
  themselves after 15 minutes) and any pushes waiting to be sent.

Open questions for the owner that affect the app:

1. **The app's bundle id and the Apple push key** (item 9). Until then
   pushes cannot be tested for real, and `APNS_TOPICS` must list the
   bundle id.
2. **The Apple provider in Supabase Auth.** Native Sign in with Apple needs
   the Apple provider enabled in the Supabase project with the app's
   bundle id. This is not on `NEEDS_FROM_OWNER.md` yet. Also: should a
   release build offer email and password at all?
3. **The control plane's public address** (items 2 and 8: Railway, and
   on Daytona's lower tiers a `*.railway.app` address). The app's release
   configuration needs it, and GitHub's callback URL depends on it.
4. **A private desktop** (item 10). If the owner chooses a second user for
   the display, the warning in section 8 changes.
5. **Distribution**: development builds register as `sandbox`, TestFlight
   and App Store builds as `production`. App Store release is out of scope
   in the plan; say which builds the owner will run.
6. **The minimum iOS version**, which no document sets.
7. **The GitHub App** (item 12), for linking against real GitHub.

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
   to look at a sleeping thread's desktop or diff has to send a message.
4. **Phase 6 is not served yet** on this branch: terminal ops answer
   `invalid_request`; files, diff, secrets and GitHub routes answer 404.
5. **Linking GitHub does not return to the app.** The flow ends on a
   server page with no redirect to an app URL scheme, so a web
   authentication session cannot finish by callback; the user closes it
   and the app re-reads `GET /v1/github/repos`.
6. **Before phase 6 there is no repository list.** The new-thread form
   needs a typed `owner/name` (`acme/web` on the local stack).
7. **Local live views are loopback-only `http`.** They work in a
   simulator on the backend's computer with a debug-only ATS exception;
   not on a phone.
8. **The fake push service delivers nothing**, and has no outside way to
   see what it received; test tap handling with `simctl push`.
9. **No paging of `GET /v1/threads` or `GET /v1/usage`** (phase 4 report,
   gap 9).
10. **No push or event says a push was dropped** (pushes are held in
    memory and rationed); the app must not rely on them for state.
11. **No route deletes an account.** App Store release is out of scope,
    but Apple requires one for apps with sign-in.
12. **Push alerts are fixed English text** with no localisation key, by
    the privacy rule that keeps thread content off the lock screen.

---

## 13. Differences found

Where the documents, fixtures and code disagree. Nothing here was changed;
each is for the orchestrator to settle.

1. **Who may write settings directly.** Decision 0003 says clients never
   write tables directly "except their own settings row". `data-model.md`
   says clients write nothing directly, and the migration grants
   `authenticated` SELECT only on `user_settings`. The app should use
   `PATCH /v1/me/settings`.
2. **Close code 1011.** `client_ws.rs` closes with 1011 when it cannot set
   up the user on connect (`ensure_user` failing). The Closing table has
   no 1011.
3. **The `trigger.received` fixture and `webhooks.md`.** The fixture
   `trigger.received__github_ci.json` has `trigger_id` `trg_…`, `ref`
   keys `repo`, `branch` and `run_url`, and a one-line `text`.
   `webhooks.md` says `trigger_id` is `github_ci:<run id>:<run attempt>`,
   `ref` holds `repo_full_name`, `branch`, `head_sha`, `run_id` and
   `run_url`, and the text quotes the log. `ref` is documented as
   free-form, so the app must not depend on its keys beyond showing
   `run_url` when present.
4. **`thread_not_active` for desktop control.** The Codes table gives it
   for files, diff or live view; `POST …/desktop/control` also answers it
   when the thread is not `active` (`desktop.rs`).
5. **Device registration when push is off.** The contract says that when
   the service sends no pushes, any bundle id is stored. The code still
   refuses one that is not shaped like a bundle id (letters, digits, dots
   and dashes, at most 155 characters) with 400 `invalid_request`.
6. **The push-default-branch fixture** has `old_sha: "1a2b3c4"`, a short
   id, where `events.md` describes full commit ids (forty zeros for a
   missing branch). Display either; do not validate the length.
7. **`caught_up.open_items`.** The contract says one entry per open item
   per delta kind; the code holds one kind per item (the kind the item
   streams: `text` for `agent_message`, `reasoning` for `reasoning`,
   `tool_output` for `tool_call`). An open item that has had no delta yet
   is sent with empty `text` at offset 0. No client difference in
   practice.
8. **Token expiry on the socket.** HTTP and the socket's opening accept a
   token up to 30 seconds past `exp` (leeway); an open socket is closed
   with 4401 at `exp` itself. Refresh ahead of expiry and this never
   matters.
9. **`unavailable` as a notice code.** The Codes table lists
   `unavailable` only as HTTP 503. `client-protocol.md` (the `Thread`
   notes) and `data-model.md` (failed resumes, the reaper's step 3b) post
   it as a `notice`, and the lifecycle code does. Section 9 lists it with
   the notices.
