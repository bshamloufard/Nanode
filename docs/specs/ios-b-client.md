# Spec: NanodeClient, the iOS app's sign-in, API, socket, store and engine

iOS build plan, phase B. One implementer, then a second agent reviews
(sign-in, stored credentials and resume logic are all here). Read
`docs/decisions/0022-ios-app-architecture.md` first, then
`docs/contracts/client-protocol.md` and `docs/contracts/events.md`, then
the command-line client this ports: `crates/nanode-cli/src/session.rs`,
`api.rs`, `client.rs`. `docs/ios-handoff.md` sections 3, 4, 5 and 9 are
the reference for what the app does with each code.

## What

A third target, `NanodeClient`, in the Swift package `ios/NanodeKit`,
depending on `NanodeProto` and `NanodeSync` and on nothing outside the
system. No UI, no `@MainActor`. Everything the interface needs comes out
of one `SyncEngine` actor as an `AsyncStream` of updates.

### Configuration and identity

- `ServerConfig { nanodeURL, supabaseURL, publishableKey }`, `Codable`,
  with a stable `cacheKey` (a hash of the control plane's address).
- `KeychainStore` protocol with a real implementation (generic password
  items, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, never
  synchronised) and an in-memory one for tests. It holds the session
  (one item per server) and the `device_id` (one per install: a
  lower-cased UUID made once).

### AuthSession (an actor)

- `signIn(email:password:)`: Supabase password grant over plain HTTPS
  (`POST <supabase>/auth/v1/token?grant_type=password`, header `apikey`),
  as `session.rs` does. `restore()` loads the stored session.
- `accessToken()`: returns a token with more than 60 seconds left,
  refreshing first when it has less. **One refresh at a time**: callers
  that arrive during a refresh wait for it. The new session is written
  to the Keychain **before** its token is returned (refresh tokens are
  single use).
- `forceRefresh()` for a 401, a 4401 and before deleting the account.
- A refresh that Supabase refuses (400/401) ends the session:
  `sessionEnded(.signInAgain)`. A refresh that fails for the network
  does not.
- `signOut()`: `POST /auth/v1/logout?scope=local`, best effort, then the
  Keychain item goes.
- Tokens, refresh tokens and passwords are never logged or put in an
  error's description.

### APIClient

Every route of `client-protocol.md` the phone uses, typed with
`NanodeProto`: threads (list, create, get, patch, delete), messages,
abort, approvals, events pages, read, artifact URL, usage (thread and
account), files, diff, live view, desktop control, me, settings patch,
models, devices (put, delete), GitHub (repos, install URL, link,
unlink), secrets (list, put, delete), delete account.

- `Authorization: Bearer` on every call. 401: refresh once, retry once.
  429: wait `Retry-After` (at most 30 seconds), retry, three attempts in
  all. Other errors are returned as `APIError { status, code, message,
  retryAfter }` with `code` the contract's code, kept when unknown.
- Timeouts: 30 seconds, except the diff (100 seconds).
- The access token goes to the control plane only. `download(_:)` of a
  signed URL sends no `Authorization` header.

### Store (SQLite, one file per server and user)

Under Application Support, excluded from backup, file protection
"complete until first user authentication". Tables: `threads` (id, raw
JSON, rev, last_applied, low_seq), `events` (thread_id, seq, raw JSON;
primary key both), `outbox` (client_msg_id, thread_id, kind, body JSON,
created_at), `account` (key, JSON).

- `apply(event:lastApplied:)` writes the event and the thread's new
  `last_applied` in **one transaction**. A thread's stored events are
  one contiguous range `low_seq…last_applied`; `prepend(page:)` extends
  it downwards only when the page ends at `low_seq - 1`.
- `dropEvents(thread:)` for a gap too large to fetch; `deleteThread`;
  `wipe()` on sign-out.
- Never stored: deltas and partial text, tokens, signed URLs, terminal
  bytes, secret values.

### Socket

`URLSessionWebSocketTask` on `GET /v1/ws?device_id=…` with the
`Authorization` header. Text frames decode to `ServerMessage` (a frame
that does not decode is dropped and counted, never fatal); binary frames
are handed on undecoded for the terminal (phase D). The close code is
surfaced as a number.

### SyncEngine (an actor)

The port of `client.rs`'s `Connection`, plus what a phone needs.

- **Connection.** `start()` connects and keeps connected while the app
  is in the foreground; `setForeground(false)` sends `presence`
  background, then closes with 1000. Backoff 0.5 s doubling to 15 s with
  the client's jitter, reset at `ready`. A `ping` op every 20 s; 45 s of
  silence is a lost connection. An `auth` op after every token refresh,
  scheduled as `client.rs` does. Close codes as the handoff's table:
  4401 refresh then reconnect at once (three in a row ends the session);
  4403 ask `GET /v1/me` once and end the session as `notAllowed` or
  `accountDeleting`; 4409 do not reconnect until the app next comes to
  the foreground; 4400 stop and report; 4429 back off from the top.
- **After every `ready`:** `presence`, then `GET /v1/threads` (applied by
  `rev`), then one `subscribe` per open thread with `after_seq =
  lastApplied` (omitted when the device holds nothing for the thread),
  then the outbox.
- **Threads.** The list lives in memory and in the store; `thread.patch`
  by `rev`, the deleted form removes the thread and its events.
- **An open thread.** `open(threadID)` loads the stored thread and the
  newest stored events (up to 400) into a `ThreadLog` seeded from the
  store, emits a snapshot at once, then subscribes when connected.
  Events are applied through `ThreadLog` only; an applied event is
  stored before it is emitted. A gap resubscribes from `lastApplied`. A
  `resync` pages `GET …/events?after_seq=` up to `last_seq` (or, past
  5,000 missing events, drops the thread's stored events and subscribes
  from the latest). `loadOlder(threadID)` reads older events from the
  store, then from `GET …/events?before_seq=`. `close(threadID)`
  unsubscribes.
- **Deltas** go through `ThreadLog` and are emitted as the item's whole
  held text, at most 30 times a second per thread.
- **Sending.** `send(threadID:text:mode:)` writes the outbox row and
  returns its `client_msg_id` at once; the engine sends it on the socket
  when live and removes the row on `ack`. No answer in 10 seconds, an
  `error` that is retryable, or a drop: it is sent again with the same
  id (on the socket, or by `POST …/messages` when the socket is down but
  HTTP works). A refusal that will not change (`invalid_request`,
  `payload_too_large`, `thread_not_found`) marks the row failed with the
  code and keeps it for the interface to show. `createThread` is an
  outbox row of its own kind, sent by `POST /v1/threads` with the app's
  thread id (200 and 201 both succeed; `thread_id_taken` picks a new id
  once). Rows go in the order they were written, a thread's creation
  before its messages.
- **Other actions.** `abort`, `decide(approval:decision:)`,
  `markRead(threadID:seq:)` (coalesced, highest wins), archive, delete.
- **Updates** (`AsyncStream<EngineUpdate>`): `connection(ConnectionState)`,
  `threads([Thread])`, `threadOpened(ThreadSnapshot)` (the thread, the
  loaded events in order, whether older ones exist, the outbox rows of
  the thread, open items' held text, terminals, desktop),
  `eventsAppended`, `eventsPrepended`, `streaming(threadID, itemID, kind,
  text)`, `outbox(threadID, rows)`, `live(threadID, terminals, desktop)`,
  `threadRemoved`, `sessionEnded(reason)`, `failure(context, APIError)`.
- **Debug:** `verify(threadID)` compares the stored events with every
  page of `GET …/events` and reports the first difference (seq missing,
  seq twice, type, `turn_id` or data differing). The exit test uses it.

## How we will know it works

`swift test` in `ios/NanodeKit`, on the Mac, with no network:

- An in-process fake control plane for tests (a `URLProtocol` stub for
  HTTP and a scripted socket behind a small `SocketTransport` protocol),
  not the Rust fakes.
- AuthSession: sign-in; a refresh near expiry; ten concurrent
  `accessToken()` calls make one refresh; the Keychain holds the new
  session before the token is used; a refused refresh ends the session;
  a network failure does not.
- APIClient: one retry after 401; `Retry-After` honoured; error bodies
  decode with unknown codes kept; no `Authorization` on a signed URL.
- Store: an event and its position are atomic (a simulated failure
  between leaves neither); contiguity on prepend; wipe.
- Engine, against the scripted socket: the opening sequence; a drop
  mid-replay and mid-stream resumes with `after_seq = lastApplied` and
  ends with exactly `1…n` stored once each; a gap resubscribes; `resync`
  pages; the outbox resends with the same id after a drop and removes
  the row on `ack`; a kill and relaunch (a new engine on the same store)
  resumes from the stored position; 4401, 4403 and 4409 behave as
  above; `thread.patch` with a lower `rev` is ignored.
- One opt-in test (skipped unless `NANODE_URL`, `SUPABASE_URL`,
  `SUPABASE_PUBLISHABLE_KEY` are set) that signs in to the local stack as
  the dev user, creates a thread, sends a scripted message, follows it to
  `turn.completed` and runs `verify`.

## What it must not break

`NanodeProto` and `NanodeSync` stay free of I/O and their tests keep
passing. The protocol is the contract's: no route, op or field is
invented here; a need the backend does not meet is reported, not worked
around.
