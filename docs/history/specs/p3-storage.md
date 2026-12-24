# Spec: object storage and the capsule service

Phase 3. One implementer. In `crates/nanode-control`: modules `objects`
(with sub-modules as needed) and `capsule`; in `crates/nanode-fakes`: module
`s3`. Read `p3-overview.md` first, then `docs/contracts/capsule.md` in
full, `daemon-protocol.md` (the requests the daemon makes, Quotas, Codes),
`data-model.md` (the `capsules` and `capsule_blobs` tables, The reaper's
sweep), and `docs/research/platform.md` section 3 and "S3 (Storage)" under
"What a local fake must emulate".

Already in the crate, written by the orchestrator: `objects.rs` with the
`ObjectStore` trait and the seat `objects::from_config`, and `capsule.rs`
with the `Capsules` trait the lifecycle implementer and the daemon gateway
call and the seat `capsule::service`. Keep the trait and the types; fill
the two seats (sub-modules such as `objects/s3.rs`, `objects/sigv4.rs`,
`objects/memory.rs`, `capsule/service.rs` and a `store/capsules.rs` are
yours to add). `Capsules::commit` returns what it committed; the caller
publishes it, so the service needs the `Store` and never the `Core`.

## What

1. **S3 client** implementing `ObjectStore`: signed requests (AWS Signature
   Version 4, header form) for HEAD, GET (streamed), PUT (small bodies:
   manifests), DELETE, and ListObjectsV2 with continuation; presigned GET
   and PUT URLs (query form) with an expiry. Path-style addressing behind
   an endpoint that has a path prefix (`…/storage/v1/s3`), which must work
   with and without a trailing slash. The signing is written here, against
   the published test vectors, with the `hmac` and `sha2` crates already in
   the workspace: no AWS SDK. Settings: `S3_ENDPOINT`, `S3_REGION`,
   `S3_BUCKET`, `S3_ACCESS_KEY_ID`, `S3_SECRET_ACCESS_KEY` (added to
   `Config` by the orchestrator; the secret has a redacting `Debug`).
   Storage answers are never trusted for more than they say: a 200 to a PUT
   is not proof of content, which is why capsules are verified by reading.
2. **An in-memory `ObjectStore`** for unit tests of everything above it,
   with fault switches (a blob that reads back corrupt, a missing blob, a
   failing put).
3. **Fake S3** (`nanode-fakes::s3`): strict where Supabase Storage is
   strict and lax where it is lax, per the research file. It verifies
   Signature Version 4 on every request, header and query form, including
   the expiry and the signed-headers list; serves PutObject, GetObject with
   a single Range, HeadObject, DeleteObject, ListObjectsV2; answers 403 to
   a bad or expired signature and 413 `EntityTooLarge` above a configurable
   object size; ignores checksum headers; lives behind a configurable path
   prefix. Handle: read, write, corrupt and delete objects directly; list
   keys; every request with whether it was presigned. Added to the
   `nanode-fakes` binary with its environment lines.
4. **Capsule service** (`capsule`), all under the thread's advisory lock
   where capsule.md says so:
   - `begin`: for each `{sha256, bytes}`, refuse malformed digests and
     sizes over the per-blob cap, refuse a capsule over the total cap,
     record the blob row, and return a presigned PUT (15 minutes) for each
     blob that storage does not hold at
     `capsules/{user_id}/{thread_id}/blobs/{sha256}`.
   - `commit`: the validation of capsule.md ("Validation on commit"),
     sizes from HEAD; assign `n`; write `manifests/{n}.json` (with `n`);
     insert the `capsules` row; move `threads.capsule_n`, clear
     `capsule_stale`, mirror `last_input_seq`; append `capsule.written`;
     keep the two newest manifests and stamp `unreferenced_since` on blobs
     no retained manifest refers to (and clear it on blobs referred to
     again).
   - `verify_latest`: stream every not-yet-verified blob of the latest
     manifest, hash it, compare with its name, record `verified_at`;
     report the first mismatch or missing blob.
   - `restore_plan(n)`: the stored manifest and a presigned GET (30
     minutes) for each blob it refers to, in the shape of
     `welcome.restore`; and which `n` to fall back to.
   - `sweep_blobs`: delete blobs unreferenced for 24 hours, and their rows.
   - `delete_all(thread)`: every object under the thread's prefix, for
     thread deletion.
   - The `storage` usage meter is phase 4: leave the seat.

## How we will know it works

- The signer reproduces the published Signature Version 4 examples (header
  and query form), and the fake S3 rejects a request the real client did
  not sign: a changed path, a changed query, a changed signed header, an
  expired presigned URL, a presigned PUT used as a GET or for another key.
- The client against the fake: every operation; a 20 MiB object streamed
  both ways without being held in memory (assert on a counting body);
  listing past one page; the endpoint with and without the trailing slash.
- Capsule service against the in-memory store and real Postgres: begin
  returns URLs only for missing blobs; a second capsule that shares blobs
  uploads only the new ones; commit refuses a manifest for another thread,
  a malformed blob reference, a missing blob, a blob whose stored size
  disagrees, a blob over the cap, a capsule over the total cap, an unknown
  schema; `n` increases by one per commit and two commits racing get
  distinct `n`; retention keeps two manifests and stamps the right blobs;
  verify catches a corrupted blob and a deleted blob and verifies each
  good blob once; the sweep deletes only what has been unreferenced for 24
  hours and never a blob of a write in progress; a commit and a sweep
  racing never lose a referenced blob.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test -p nanode-control`, `cargo test -p nanode-fakes` pass.

## Must not

- Touch `lifecycle.rs`, `daemon_ws.rs`, `api.rs`, `app.rs`, `core.rs`,
  `crates/nanode-daemon`.
  The daemon gateway's dispatch of `capsule.begin` and `capsule.commit` to
  your functions is the lifecycle implementer's.
- Put a storage credential in a log line, an error message or a URL that is
  logged. Presigned URLs are secrets: never logged, never in an event.
- Fetch a URL that came from a daemon.
