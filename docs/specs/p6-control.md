# Spec: terminal relay, files, diffs and secrets in the control plane

Phase 6. One implementer. In `crates/nanode-control`: new modules
`terminals` and `secrets`, the terminal ops and binary frames in
`client_ws.rs` and `daemon_ws.rs` (the seats are marked "Seat (phase 2)"
and "Seat (phase 6)"), `store/secrets.rs`, one migration
(`supabase/migrations/20261207000000_secrets.sql`), and tests. Read
`p6-overview.md` first, then `client-protocol.md` (`term.*`, "Binary
frames", the files, diff and secrets routes, Secrets, Closing, Codes),
`daemon-protocol.md` ("WebSocket framing", `term.*`, Terminals, `fs.read`,
`git.diff`, `secrets.list`, `secrets.changed`, Secrets), `data-model.md`
(`user_secrets`) and decision 0019 (rules 9 to 12).

## Seams already written

- `nanode_proto`: every message this piece sends or reads, including
  `ControlToDaemon::SecretsChanged` and `codes::TERMINAL_LIMIT`.
- Another implementer works in the same crate on `github`, `webhooks` and
  `triggers`, with its own migration (`20261207100000_…`). You will both
  add routes in `api.rs`, settings in `config.rs` and fields to the app
  state: keep your additions together, on their own lines, so the
  orchestrator can join them.

## What

1. **Terminal relay.** A client's `term.open` wakes the thread like a
   message does (reason `terminal`), waits for it to be `active` with its
   daemon connected (at most 90 seconds, then `unavailable`), sends
   `term.open` to the daemon, maps the daemon's `number` to a `channel`
   on that client socket, and answers `term.attached`. Binary frames are
   relayed both ways with the header rewritten, without being parsed,
   stored, logged or batched. `term.resize` and `term.detach` are
   forwarded. When a client socket closes, each of its attaches is
   detached at the daemon. When the daemon's connection ends (a pause, a
   loss) every channel attached through it gets `term.closed` without
   `exit_code`; when the daemon reports a terminal ended
   (`terminal.closed`), its channels get `term.closed` with the exit
   code. `caught_up.terminals` comes from the daemon's last `status`.
   Only the thread's owner may open a terminal; another user's thread is
   `thread_not_found`.
2. **Limits**, as the client contract states them: 8 channels per
   socket and 16 per thread (`terminal_limit`); `cols` and `rows` ranges;
   input frames of at most 64 KiB (close 1009); a frame for a channel
   the socket does not hold is dropped and counted; a client that sends
   input faster than the daemon's connection takes it is slowed by not
   reading its socket, never buffered without bound; output to a slow
   client follows the socket's existing too-slow rule (4408). State the
   bound on memory per socket and per thread in your report.
3. **Opening a terminal counts as use**: it moves `last_used_at` as a
   live-view request does.
4. **`GET /v1/threads/{id}/files`** and **`GET /v1/threads/{id}/diff`**:
   only for an `active` thread of the caller (`thread_not_active`
   otherwise; `thread_not_found` for another user's), forwarded as
   `fs.read` and `git.diff`, answered within 10 seconds or `unavailable`.
   `path` is passed as given; the daemon confines it.
5. **Secrets API**: `GET`, `PUT`, `DELETE /v1/secrets…` as the contract
   defines them (the name rule and reserved names, 1 byte to 64 KiB, no
   NUL, at most 100 per user). Values are encrypted with AES-256-GCM
   under a key from `SECRETS_ENCRYPTION_KEY` (32 bytes, base64).
   `SECRETS_ENCRYPTION_KEYS` = `version:key,…` may be given instead so a
   key can be rotated: the highest version encrypts, any listed version
   decrypts. A nonce is made at random for each write; the user id and
   the name are the associated data, so a row cannot be moved to another
   user or name. A key that is not 32 bytes stops the control plane at
   start with a message that does not print it. With no key configured
   the routes answer `unavailable` and `secrets.list` answers an empty
   list, with one warning logged at start. Use a maintained AEAD crate;
   write no cipher or key derivation.
6. **`secrets.list`** for a daemon: the thread owner's secrets, decrypted,
   never logged and never stored in `daemon_requests` (a repeat decrypts
   again). A row that does not decrypt is left out and logged by name,
   not by value. After a secret is set or deleted, every connected
   daemon of that user's threads is sent `secrets.changed`.
7. **Deleting a user or a thread** removes what this phase adds.

## How we will know it works

Against real Postgres with a scripted daemon (the daemon tests' kind):

- relay: bytes typed by the client reach the daemon with the right
  number and come back with the right channel; two clients on one
  terminal; channel numbers are not reused; a client's close detaches at
  the daemon; another user's `term.open` on the thread is refused; frames
  for a channel the socket does not hold are dropped;
- `term.open` on a cold thread wakes it and attaches once it is active;
  on a `failed` thread it is refused at once; with no daemon after the
  wait it is `unavailable` (shorten the wait in the test by a setting);
- the daemon's connection ends: channels get `term.closed` without a
  code; `terminal.closed` gives one with the code; after a reconnect the
  client attaches again;
- limits: the ninth channel and the seventeenth attach are refused; an
  oversized input frame closes the socket with 1009; a flood of input
  while the daemon's side is stalled does not grow memory (assert on the
  queue's length) and resumes;
- nothing of a terminal's bytes is in the database or the captured log;
- files and diff: forwarded, refused when not active, refused for
  another user's thread, time out cleanly;
- secrets: set, list (no values), overwrite, delete; the stored row is
  not the value; a row copied to another user or to another name fails
  to decrypt; rotation (write with version 1, add version 2, read both,
  new writes use 2); a wrong key fails closed; the size and count limits;
  bad and reserved names refused; no key configured;
- `secrets.list` returns the owner's secrets only, and nothing of a value
  is in `daemon_requests`, the events or the captured log;
  `secrets.changed` reaches the user's connected daemons and nobody
  else's;
- deleting the user removes the rows.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test -p nanode-control` pass.

## Must not

- Touch `github.rs`, the git proxy, `webhooks`, `triggers`,
  `lifecycle.rs` beyond calling the existing wake, `crates/nanode-daemon`,
  `crates/nanode-fakes`.
- Store, log or put in an event a terminal byte or a secret's value.
