# Spec: artifacts with bytes, live view and control in the control plane

Phase 5. One implementer. `crates/nanode-control` (a new `artifacts`
module, `api.rs`, `daemon_ws.rs`, `store/artifacts.rs`, migrations
`20261206000000_…` upwards), `crates/nanode-sandbox` (the local provider's
`expose_port` and revocation). Read `p5-overview.md` first, then
`daemon-protocol.md` (`artifact.*`, Quotas, Codes), `client-protocol.md`
(the artifact URL endpoint, "Live view", the desktop endpoints, Codes),
`events.md` (`artifact.created`), `data-model.md` (`artifacts`, the
sweep), `sandbox-provider.md` (`expose_port`, `LiveViewKind`).

## What

1. **`artifact.begin` / `artifact.commit`**: begin checks kind, size and
   the per-artifact and per-thread caps, records the artifact as pending,
   and answers a signed PUT for one key
   (`artifacts/{user_id}/{thread_id}/{artifact_id}`) with the size signed
   in; commit takes the size from storage, refuses a missing or mis-sized
   object, appends `artifact.created` (with `stored: true`, `expires_at`
   30 days ahead for video), and counts the bytes toward the thread's
   stored bytes. Both follow the phase 3 rules: no storage call inside a
   transaction, nothing signed is stored, requests are bound to the
   connection's generation.
2. **`GET /v1/threads/{id}/artifacts/{artifact_id}/url`**: for the thread's
   owner, a signed GET good for a few minutes; `artifact_not_found` for
   another user's, an unknown or an expired one.
3. **Expiry and deletion**: the sweep deletes the bytes of artifacts past
   `expires_at` and marks them so; thread deletion deletes the thread's
   artifact objects (phase 3 left this seat).
4. **Live view**: `POST …/desktop/live-view` on an `active` thread asks
   the daemon `desktop.start`, then the provider `expose_port` for the web
   port, and answers `{url, kind, expires_at}`; `thread_not_active` and
   `desktop_unavailable` as the contract says. Handles are remembered so
   they can be revoked when the desktop stops and when the thread leaves
   `active`.
5. **Control**: `POST …/desktop/control {holder}` forwards
   `desktop.control`; `caught_up.desktop` and `thread.patch` carry the
   state the daemon reports.
6. **The local provider's `expose_port`**: a small reverse proxy on a
   loopback port that forwards HTTP and WebSocket to the sandbox's port
   only for requests carrying the random token in the URL it returned,
   until its expiry or its revocation.
7. **Push**: nothing to build. Phase 4's sender already pushes for an
   `artifact.created` of kind `video` or `pull_request`; add a test that a
   committed video sends one.

## How we will know it works

Against real Postgres, the in-memory bucket and an in-test daemon: begin
and commit with every refusal (over each cap, wrong size, missing object,
a second commit, another thread's artifact id, a stale generation); the
URL endpoint for owner, other user, unknown, expired; the sweep deletes
expired bytes once; thread deletion leaves no artifact object; live view
starts the desktop once, signs a URL, and revokes on stop, on pause and on
delete; control reaches the daemon and the state reaches clients; the
local provider's proxied URL carries a WebSocket, refuses a wrong token,
and stops answering after expiry and after revocation.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test -p nanode-control -p nanode-sandbox` pass.

## Must not

- Touch `crates/nanode-daemon`, `crates/nanode-e2e`, `crates/nanode-cli`,
  `extensions/nanode`.
- Weaken a rule of decisions 0016 or 0017. In particular: a live view or a
  running desktop must not by itself keep a machine awake past the idle
  time (only inputs do), and the artifact requests are bound to the
  thread and generation of the daemon's connection, never to an id the
  daemon sends.
- Proxy desktop pixels through the control plane, or put a storage path or
  a signed URL in an event or a stored row.

## After the reviews

What the reviews changed in this spec
([decisions](../reports/phase-5/fix-decisions.md)); the contracts
([daemon-protocol.md](../../contracts/daemon-protocol.md), "Stored
artifacts"; [client-protocol.md](../../contracts/client-protocol.md), "Live
view", "Control" and "Artifacts") are the law.

- Item 1: the media types a kind may have are a fixed list, signed into
  the upload and the download; downloads are attachments. An upload URL
  never outlives its row's pending window. A storage fault answers
  `internal`.
- Item 3: the storage meter is counted again after bytes expire through a
  table of recounts owed (`storage_recounts`), so a failed recount is not
  lost; a thread being deleted is skipped.
- Item 4: the URL is built under the bridge's secret path
  (`desktop.start`'s `web_path`). Two live views per thread, six requests
  a minute per user. A web port below 1024 or one the provider reserves
  is refused. A desktop that stops while its view is being made has the
  view revoked. Exposing and remembering happen in a task the request's
  timeout cannot cancel.
- Item 5: the user can be given control only while the thread has an open
  live view, and control goes back to the agent when the last one ends.
  The control plane never sends `desktop.stop`: the desktop stops with
  the machine's pause.
- Item 6: the local provider also starts each daemon in a session of its
  own, so that pause and destroy reach the desktop, the browser and the
  recorder.
- A control-plane restart forgets its live views: their URLs end at their
  own expiry (15 minutes), and control is not handed back until the
  desktop stops. A known gap.
