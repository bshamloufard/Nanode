# iOS phase B: the second-agent review of sign-in, credentials and resume

2026-12-04. A second agent, which wrote none of it, reviewed
`ios/NanodeKit/Sources/NanodeClient` and `NanodeSync` at commit 09dd1cf
against the client protocol, `events.md`, the command-line client and
the handoff. "Proved" means it wrote a throwaway test or ran a local
server that showed the fault. **None of these is fixed yet.**

## What it found sound

It could not make the store hold a `seq` twice, skip one, or advance
`last_applied` past an event it had not stored: the event and the
position are one transaction, a non-contiguous event is refused, an event
is stored before it is emitted, `after_seq` is always the stored
position, and a kill at any point leaves the store the source of truth.
Deltas, the outbox's use of one `client_msg_id` on every resend,
credential handling (tokens never printed, never in a URL, never sent to
a signed URL; the session written to the Keychain before its token is
used; one refresh at a time), the Keychain attributes, the close codes,
the SQL and the timeline reducer were checked and stand.

## Findings, most serious first

| # | Severity | What goes wrong | Where | Proved | Smallest fix |
|---|---|---|---|---|---|
| 1 | Blocker | A `resync` whose page request fails resubscribes at once, gets `resync` again, and loops with no backoff: 3,228 subscribes in 300 ms with the events route answering 500 | `SyncEngine.swift`, `pageResync` | Yes | Count failures per thread and wait `backoff(n)` before resubscribing; reset at `caught_up` |
| 2 | Should fix | Socket sends are pipelined, so a transient error on message A while B is acknowledged leaves the server holding B before A | `SyncEngine.swift`, `pumpOutbox` | Yes | One unacknowledged socket send per thread |
| 3 | Should fix | Two overlapping thread-list refreshes can remove a live thread and delete its unsent messages | `SyncEngine.swift`, `refreshThreadList` | Yes | One refresh at a time; never delete outbox rows because a list left a thread out |
| 4 | Should fix | The Supabase token requests follow redirects, so a redirect would carry the password or refresh token to another origin | `HTTPTransport.swift` | Yes | Refuse redirects on every request but an artifact download |
| 5 | Should fix | A `URLSession` and its delegate leak on every connection the server or the network closes | `Socket.swift` | Read only | Close the connection after its run loop returns |
| 6 | Should fix | A second 401 after a refresh does not end the session, and outbox rows refused that way retry forever | `APIClient.swift` | Yes | End the session as "sign in again" |
| 7 | Should fix | A 4403 close followed by `GET /v1/me` failing for the network ends the session as "not allowed", which does not wipe the cache of an account that is in fact being deleted | `SyncEngine.swift`, `forbidden()` | Yes | Wipe when `/v1/me` does not answer, or ask again first |
| 8 | Should fix, low | A mark-read that fails is never sent again for the same `seq` | `SyncEngine.swift`, `flushReads` | Yes | Record it as sent only on success |
| 9 | Note | A Keychain or ended-session failure marks queued messages permanently failed though the server never refused them | `APIClient.swift` | Read | Treat `client.signed_out` as not permanent |
| 10 | Note | A connection that reached `ready` and was then ended by the silence watchdog does not reset the backoff; a slow thread-list read (rate-limited) can make the watchdog kill a healthy socket | `SyncEngine.swift` | Read | Keep `readySeen` until the run reports; read frames while the list loads |
| 11 | Note | The `thread_id_taken` rename updates rows one at a time outside a transaction, and a second `thread_id_taken` retries forever | `SyncEngine.swift` | Read | One transaction; make the second refusal permanent |
| 12 | Note | The refresh task's clean-up can clear a newer task | `AuthSession.swift` | Read | Clear only if it is still this task |
| 13 | Note | No migration story for the store (`user_version` written, never read); one undecodable outbox row stops the whole outbox loading; events are stored re-encoded, not byte for byte | `Store.swift` | Read | Read the version at open; skip a bad row |
| 14 | Note | Four tests assert less than their names say (the system Keychain test returns early under `swift test`; "kill and relaunch" calls `stop()`; the resend test checks only "two or more sends"; nothing tests outbox order under errors) | `Tests/NanodeClientTests` | Read | Tighten them with the fixes above |

## What it could not check

The real Keychain and file protection on a device, how
`URLSessionWebSocketTask` reports close codes and redirects, and what
iOS does to the socket when it suspends the app.
