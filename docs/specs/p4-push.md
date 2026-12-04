# Spec: push notifications

Phase 4. One implementer. In `crates/nanode-control`: `push.rs` (and a
`push/` directory if you want one), `store/devices.rs`, presence in
`hub.rs` and `client_ws.rs`, new migrations (`20261205100000_…` to
`20261205190000_…`), and `tests/push.rs`; in `crates/nanode-fakes`:
`apns`. Read `p4-overview.md` first, then `client-protocol.md` (the device
endpoints, `presence` on the socket, "Push notifications"),
`data-model.md` (`devices`, `user_settings.notify`), and
`docs/research/platform.md` (the APNs section and "What a local fake must
emulate").

## Seams already written

- `push.rs`: the trait `Pusher` (`committed(&self, core, user_id,
  events)`, called by `Core::publish` after every commit's fan-out; it
  must queue and return, never wait), `off()`, `from_config(config, http)`
  (returns `off()` today: yours to fill in), and `routes()` (merged into
  the API router: the seat for the two device routes).
- `Core::push`, `CoreParts::push`, `Deps::push` (a test's own `Pusher`).
- `Config::apns` (`ApnsConfig`: `APNS_TEAM_ID`, `APNS_KEY_ID`,
  `APNS_PRIVATE_KEY`, `APNS_BASE_URL` and `APNS_SANDBOX_BASE_URL` with
  Apple's hosts as defaults; `None` when the team id is unset).

## What

1. **Devices.** `PUT /v1/devices/{device_id}` and
   `DELETE /v1/devices/{device_id}` as the contract defines them,
   including "a token belongs to one device of one user at a time".
2. **Presence.** The socket's device identity and its `presence`
   (foreground or background, and the thread on screen) held per
   connection, so the sender can apply the contract's skip rule.
3. **The sender.** Token-based authentication (an ES256 token from
   `APNS_TEAM_ID`, `APNS_KEY_ID`, `APNS_PRIVATE_KEY`, reused for up to 50
   minutes), HTTP/2 to `APNS_BASE_URL`, one request per device with the
   headers and payload the contract and the research file give
   (`thread_id`, `seq`, `kind` beside `aps`; a collapse id per thread and
   kind). Sandbox and production devices go to their own hosts. With no
   APNs settings the sender is off and says so once at start.
4. **When.** After the commit of: `turn.completed` (`turn_done`), an
   approval request (`needs_input`), a video or pull-request artifact
   (`artifact`); each only if the user's `notify` flag is on and the
   device is not skipped. Sending never delays or fails the commit: it is
   queued in memory after the commit, bounded, and a full queue drops the
   oldest with a count in the log.
5. **Answers.** 200: done. 410, or 400 with `BadDeviceToken` or
   `Unregistered`: remove the token from the device. 403
   `ExpiredProviderToken`: make a new token and retry once. 429 and 5xx:
   retry with backoff a few times, then drop. No token or payload is ever
   logged.
6. **Fake APNs** (`nanode-fakes::apns`): HTTP/2 without TLS, verifies the
   ES256 token against a public key given at start, its age, the topic and
   push-type headers and the payload size limit; answers per the research
   file; can be told to answer a given device token with a given error;
   records every push. Added to the `nanode-fakes` binary.

## How we will know it works

- device routes: upsert, the one-device-per-token rule across two users,
  delete of an unknown device, another user's device untouched;
- each trigger sends exactly one push per eligible device with the right
  kind, thread and `seq`; none when the flag is off; none to a device in
  the foreground on that thread, one to the same user's other device;
- a device whose socket closed is pushed to; a device on another thread is
  pushed to;
- an unregistered token is removed and not tried again; an expired
  provider token is renewed once; 5xx is retried then dropped without
  touching the thread;
- the fake rejects a token signed with another key, an old token, a
  missing topic and an oversized payload, and the sender's requests pass
  all of those checks;
- a commit is not slowed by a fake that never answers (assert on time),
  and the service still shuts down promptly.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test -p nanode-control`, `cargo test -p nanode-fakes` pass.

## Must not

- Touch `lifecycle.rs`, `store/lifecycle.rs`, `metering.rs`,
  `store/usage.rs`, `core.rs`, `config.rs`, `app.rs`, `api.rs`, the
  proxies, `crates/nanode-daemon`, `crates/nanode-proto`. If you need a
  change in one of them, make the smallest one and say so in your report.
- Put message text, file names or repository names in a push payload
  beyond what the contract allows.
- Log a device token, the provider token, the private key or a payload.
