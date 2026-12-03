# Phase 3 security review

Branch `phase-3-sleep-and-capsule`, commit `ef45bd7`, reviewing what
`git diff 3e55c4d..ef45bd7` adds: object storage and request signing, the
capsule service, the lifecycle (pause, archive, restore, re-drive, delete,
reaper, cron endpoints), and the daemon's capsule writer and restorer.
Read-only review. Nothing was built or run in the checkout.

The threat model is phase 1's: the sandbox is hostile. The agent user and
every process it runs are attackers; so is a daemon whose machine has been
taken over (root in the sandbox is not supposed to be reachable, decision
0015, but the control plane must not depend on that); so is a second user of
the service.

The isolation between threads holds. Every storage key is built from the
user and thread ids of the database row behind the daemon's token and a
digest that is checked to be 64 hex characters; a presigned URL is bound to
one key, one method and its lifetime; the manifest's thread, sizes and `n`
are not trusted. The daemon does all work on the agent's files as the agent
user, so the restorer cannot be turned against root through paths the agent
controls. What is weak is resource control: a hostile daemon can stall the
control plane's database for every user with a handful of requests, and the
per-capsule storage caps do not limit what can actually be uploaded.

## Findings

| # | Severity | Where | Finding | Status |
|---|---|---|---|---|
| 1 | high | `crates/nanode-control/src/capsule/service.rs:94-150,152-229,313-343`, `store/capsules.rs:88-97`, `daemon_ws.rs:950-972` | `capsule.begin` and `capsule.commit` make storage calls while holding a pooled database connection and the thread's advisory lock, with no bound on blobs per call and no per-connection concurrency limit: one daemon exhausts the pool (10 connections) for every user | confirmed code path |
| 2 | medium | `capsule/service.rs:100-146`, `objects/s3.rs:320-328`, `objects/sigv4.rs:202-233`, `store/capsules.rs:221-233` | The size caps are checked against the daemon's claims, not against what is uploaded: zero-byte claims, unlimited upload URLs, uploads of any size, overwrites after commit, and unreferenced uploads kept alive indefinitely by naming them in later `begin`s | confirmed code path |
| 3 | low | `lifecycle.rs:835-897,1029-1036`, `daemon_ws.rs:822-828`, data-model.md "Archiving destroys nothing unverified" | A thread can keep its machine forever: a capsule that never succeeds (an unprivileged agent can arrange it) cycles warm, wake, pause without limit, and a daemon's activity reports keep a thread `active` with no turn | confirmed |
| 4 | low | `daemon_ws.rs:1341-1398`, `store/requests.rs:112-125` | Presigned upload URLs are stored in plain text in `daemon_requests` for 24 hours and replayed | confirmed |
| 5 | low | `daemon_ws.rs:1333-1398`, `capsule/service.rs:152-174`, `lifecycle.rs:944-981` | Capsule requests are not bound to the connection's generation or the thread's state; a commit that lands during deletion leaves a manifest in storage after the thread is gone | suspected (race) |
| 6 | low | `objects/sigv4.rs:202-218`, `objects/s3.rs:320-328` | A presigned PUT signs only `host`; that it cannot be turned into another operation (`x-amz-copy-source`, a copy from another user's key) depends on the storage service refusing unsigned `x-amz-*` headers, which is unverified for the production store | suspected |

Count: 0 critical, 1 high, 1 medium, 4 low.

## Details

### 1. One daemon can exhaust the control plane's database pool (high, confirmed code path)

`CapsuleService::begin` (`capsule/service.rs:126-148`) opens a transaction
(`Store::capsule_tx`, `store/capsules.rs:88-97`: `pool.begin()` then
`pg_advisory_xact_lock`), and then, for every digest in the request, calls
`self.objects.head(&key)`, a network round trip to storage with a 60-second
timeout (`objects/s3.rs:26`), before committing. `commit` does the same for
every part of the manifest and then `PUT`s the manifest (`service.rs:170-229`).
The sweep holds one transaction per thread while it deletes every old blob of
that thread (`service.rs:318-334`).

Nothing bounds the work:

- `CapsuleBegin.blobs` is an unbounded `Vec` (`nanode-proto/src/daemon.rs:667-670`).
  A 16 MiB frame (`daemon_ws.rs:42`) holds about 190,000 entries.
- `begin` checks each claim against the per-blob cap and the claims' sum
  against the per-capsule cap, but a claim of 0 bytes passes both (finding 2),
  so the entry count is free.
- Daemon requests are each `tokio::spawn`ed (`daemon_ws.rs:950-972`) with only
  a rate bucket of 20 per second averaged over 10 seconds, so 200 can start at
  once. A second `begin` for the same thread waits inside
  `pg_advisory_xact_lock` while holding its pooled connection.
- The pool has 10 connections and a 10-second acquire timeout
  (`store/mod.rs:103-109`, `DATABASE_MAX_CONNECTIONS` default 10).

Attack: a daemon under the attacker's control (root in its sandbox) sends ten
`capsule.begin` requests with distinct keys, each naming 190,000 fresh
digests with `bytes: 0`. The first takes the advisory lock and issues 190,000
sequential HEAD requests (at 20 ms each, about an hour); the other nine wait
on the lock, each holding a connection. All ten connections are now held.
Every other database user in the process (client API, event appends, the model
and git proxies' authorisation, the reaper) fails after 10 seconds with a pool
timeout, for every user, for as long as the daemon keeps it up. The spawned
tasks keep running after the socket closes, so disconnecting the daemon does
not end it. `note_begin` also inserts a `capsule_blobs` row per digest
(190,000 rows a request), which the hourly sweep then works through one
DELETE call at a time inside one transaction.

Without an attacker: the same structure turns a storage slowdown into a
database outage. With HEADs timing out at 60 seconds, ten capsule writes in
flight at the ends of turns hold the whole pool.

Phase 1 rated memory exhaustion by deltas (its finding 5) medium under the
same precondition. This one is rated higher because ten small requests are
enough, it reaches every tenant through the database, and ordinary storage
trouble triggers it too.

Fix:

- Never hold a pooled connection across a storage call. In `begin`, read and
  write the rows in a short transaction, commit, then do the HEADs and
  presigning; in `commit`, do the HEADs first (content-addressed blobs do not
  change meaning), then take the lock for the short validation-and-record
  transaction, and `PUT` the manifest before or after it, not inside. The
  sweep can list what to delete under the lock, delete outside it, and remove
  rows in a second short transaction.
- Bound `capsule.begin` to a small number of blobs (a capsule has
  3 + 2 × repositories parts; 256 is generous) and the manifest's repository
  count, refusing with `quota_exceeded`.
- Allow one capsule request at a time per connection (or per thread), and
  give capsule work its own small semaphore so it cannot take more than a
  share of the pool.
- Cancel a request's task when its connection closes.

### 2. The size caps do not limit what is uploaded (medium, confirmed code path)

The contract (daemon-protocol.md, Quotas) caps a blob at 512 MiB and a
capsule at 2 GiB. The code enforces those on the numbers the daemon claims in
`capsule.begin` and, at commit, on the sizes storage reports for the blobs a
manifest names. Neither limits what the daemon can put in the bucket:

1. **Zero-byte claims.** `begin` (`service.rs:100-123`) accepts any number of
   blobs claimed at 0 bytes and returns an upload URL for each one storage
   lacks.
2. **Uploads of any size.** The presigned PUT signs only `host` and uses
   `UNSIGNED-PAYLOAD` (`s3.rs:320-328`, `sigv4.rs:202-233`). Neither the
   length nor the content is bound, so each URL accepts an object up to the
   storage service's global object size limit (the fake's default of 50 MiB
   mirrors Supabase's default; it is configurable up to hundreds of GiB).
3. **Overwrite after commit.** A URL stays valid for 15 minutes
   (`capsule.rs:56`). After a commit has checked a blob's size, the daemon
   can PUT a different, larger body to the same key. The committed record
   keeps the old size; the per-capsule cap no longer describes storage.
4. **Junk kept alive.** Blobs that no commit refers to are swept 24 hours
   after `unreferenced_since`. `note_begin` (`store/capsules.rs:221-233`)
   resets `unreferenced_since` to now for every named row that is not
   referenced, so a daemon that names its junk digests in a `begin` once a day
   keeps them indefinitely (HEAD finds them present, so no URL is issued and
   no size is checked).

Attack: a hostile daemon calls `capsule.begin` 20 times a second, each time
with a few thousand fresh digests at 0 bytes, and uploads the largest body
the store accepts to each URL. Storage grows at the speed of the sandbox's
network link, far past 2 GiB, and stays. The bucket is shared by every
user: when the project reaches its storage quota or the operator's spend cap,
every thread's capsule upload fails, every thread pauses `capsule_stale`, and
nothing can be archived (finding 3). A verify also streams whatever is at the
key, however large, through the control plane (`service.rs:78-89`).

Fix:

- Require each claim to be at least 1 byte and cap the number of blobs per
  `begin` (finding 1).
- Sign `content-length` into the presigned PUT (add it to `SignedHeaders`
  with the claimed size), so a body of another length is refused. Where the
  store supports it, also sign `x-amz-checksum-sha256` (or a real
  `x-amz-content-sha256`) with the digest, so the store refuses a body that
  does not match its name, and `If-None-Match: *` so an object cannot be
  overwritten. Check what the production store honours (finding 6).
- Keep a per-thread total of bytes handed out in upload URLs and not yet
  committed, and refuse `begin` with `quota_exceeded` past the per-capsule
  cap.
- Let `begin` refresh `unreferenced_since` only for rows it created within
  the last day, not for any row it is named.
- Shorten the upload TTL to what one blob needs (a few minutes plus size over
  a floor bandwidth).

### 3. A thread can keep its machine forever (low, confirmed)

Two ways, both by design in the current contracts:

- **A capsule that never succeeds.** A thread with `capsule_stale` is never
  archived. Each `warm_to_cold_secs` the reaper wakes it (`lifecycle.rs:1029-1036`),
  it pauses at once, the write fails again, and it goes back to `warm`
  (`lifecycle.rs:884-896`; data-model.md, "Archiving destroys nothing
  unverified"). There is no limit on the cycles. An unprivileged agent can
  make every write fail: commit a 600 MiB file (the bundle is over the
  512 MiB blob cap, so `begin` refuses), or record enough
  `record_setup_step` commands (4 KiB each, no count limit,
  `core.rs:2285-2303`) that the manifest no longer fits a 16 MiB frame. A
  daemon under the attacker's control can do it more simply by uploading one
  blob whose content does not match its name. The paused machine's disk is
  kept for ever, and the machine runs for a while once an interval
  (default and minimum `warm_to_cold_secs` is an hour).
- **Activity reports.** `status.last_activity_at` that moves, or any delta,
  resets `last_used_at` (`daemon_ws.rs:822-828`, `791-802`,
  `store/threads.rs:320`). A daemon under the attacker's control that reports
  activity every minute with no turn open keeps the thread `active` (full
  compute) for ever; the turn limits only apply to open turns.

Budgets are phase 4, so today this is cost, not data. Fix: count failed
capsule cycles and, after a few, post a notice and stop waking the thread
for `capsule_stale` (leave it `warm` until a user message, or archive with the
last verified capsule and a `restored_older_capsule`-style notice); outside a
turn, let only user inputs, terminal traffic and live views move
`last_used_at`, not daemon reports.

### 4. Presigned upload URLs are stored in `daemon_requests` (low, confirmed)

`capsule_begin` stores its result for the request key with `store_ok`
(`daemon_ws.rs:1341-1359`, `1374-1384`), which serialises
`CapsuleBeginResult` to JSON. `Secret` serialises transparently, so every
`put_url`, signature included, lands in `daemon_requests.response` and stays
there until the sweep deletes rows older than 24 hours
(`store/lifecycle.rs:1122-1128`). The module itself says a presigned URL is a
credential that must not be logged or put in an event (`objects.rs:8-10`).
Anyone who can read that table (a database dump, a support query, a backup)
can, within the URL's 15 minutes, write any content to that thread's blob key,
which then fails verification or, if it is not yet committed, becomes part of
the next commit. The stored answer is also replayed to a resend after the
URLs have expired.

Fix: store the `missing` digests only, and presign again when the stored
answer is replayed (the URLs are cheap and local to sign).

### 5. Capsule requests are not bound to generation or state (low, suspected race)

`RequestCtx` carries the thread and user ids but not the connection's
generation (`daemon_ws.rs:1333-1339`), and `CapsuleService::begin` and
`commit` check only that the thread exists and belongs to the user
(`service.rs:126-130`, `170-174`). A daemon is admitted only at its
generation, but a request already spawned keeps running after its socket is
closed, the generation bumped, or the thread moved to `deleting`.

The consequence that matters: `carry_delete` (`lifecycle.rs:944-981`)
destroys the machines, then lists and deletes the thread's prefix
(`delete_all`, without the thread's capsule lock), then deletes the rows. A
`capsule.commit` that arrived before the machine was destroyed and is still
in its HEAD calls can `PUT` its manifest after `delete_all` has listed the
prefix. The rows then go with the thread, nothing refers to the object, and
the manifest (repository remotes, branch names, the names of omitted and
ignored files) stays in the bucket after the user deleted the thread. A
commit from a replaced generation can likewise land after the new machine has
restored, moving `capsule_n` back to the old machine's state. Not
demonstrated; the window is the length of an in-flight commit.

Fix: give `CapsuleThread` the generation; in the capsule transaction require
the thread's generation to match and its state to be `waking` (after
`restore.done`), `active` or `pausing`. Take the capsule lock in `delete_all`
(or set a flag under it that every later begin and commit refuses), and list
the prefix once more after the rows are gone.

### 6. A presigned PUT signs only `host` (low, suspected)

`sigv4::presign` signs `host` and nothing else (`sigv4.rs:202-218`); its
comment says the bearer may send any other header. With AWS S3 a request
signed in the query that carries an unsigned `x-amz-*` header is refused, and
the fake S3 does the same (`nanode-fakes/src/s3/sigv4.rs`, "is sent but not
signed"). If the production store (Supabase Storage's S3 endpoint) does not
refuse them, a hostile daemon could add `x-amz-copy-source:
<bucket>/capsules/<other user>/<other thread>/blobs/<digest>` to its PUT and
have the store run a CopyObject with the control plane's bucket-wide
credentials into its own key; its next restore would then download the other
user's blob. This needs the other user's id, thread id and a blob digest, none
of which is exposed today, so even if the store is lax the attack is hard.
Not verified: how the production store treats unsigned headers on presigned
requests.

Fix: test the production store with a presigned PUT carrying an unsigned
`x-amz-copy-source` and `x-amz-meta-*` header, and keep that test. Signing
`content-length` and a checksum (finding 2) narrows what a URL can do in any
case.

## Tests that would pass without the defence

- **The gateway's binding of capsule calls to the token's thread.** Every
  test that sends `capsule.commit` over the daemon socket (`sleep.rs` through
  `tests/common/mod.rs:1276-1297`) uses `ScriptedCapsules`, whose `commit`
  never compares the manifest's `thread_id` with the thread it is given
  (`common/mod.rs:562-600`). The real service's check is tested only by
  calling the service directly with the right ids (`capsules.rs:321-337`). If
  `RequestCtx::capsule_thread` took the ids from the manifest, or the commit
  check were removed, nothing would fail end to end. A socket test with the
  real service and another thread's manifest is missing.
- **The agent-user split of capsule work.** `as_root_the_capsule_is_written_and_restored_as_the_agent_user`
  (`nanode-daemon/tests/capsule.rs:421-478`) skips unless the test runs as
  root with Pi installed, so in ordinary CI it proves nothing; every other
  capsule test runs the agent ops in-process as the test user. Even as root it
  checks file ownership only: no test plants a symbolic link in the workspace
  to a root-only file (the daemon's token files, `/etc/shadow`) and checks the
  capsule holds the link and not the content, or that a restore cannot write
  through one as root.
- **Size caps against hostile claims.** The quota tests (`capsules.rs:321-412`)
  upload exactly what they claim. Nothing tests zero-byte claims, an upload
  larger than its claim, an overwrite after commit, or a `begin` with
  thousands of digests (findings 1 and 2).
- **Deleting another user's thread.** `DELETE /v1/threads/{id}` is tested for
  the owner and for a thread that does not exist (`client.rs:50-66`,
  `sleep.rs:671-752`), not for another user's thread. The code checks
  ownership through `user_thread` (`api.rs:290-298`).
- **Cron with no secret configured.** `the_cron_endpoints_want_the_secret`
  covers a missing, wrong and empty bearer with a secret set, not a service
  with `CRON_SHARED_SECRET` unset. The code refuses then (`api.rs:310-322`).

These would fail if their defence were removed: presigned URLs used for
another key, another method, a longer expiry, or after expiry
(`objects_s3.rs:257-290`); the fake's refusal of a changed path, query,
signed header, unsigned `x-amz-*` header and wrong secret
(`objects_s3.rs:293-369`); a manifest of another thread, an unknown schema,
malformed blob references, a missing blob, a size that disagrees with
storage, and the per-blob and per-capsule caps on honest claims
(`capsules.rs:321-412`); verification catching a corrupt blob
(`capsules.rs:469-527`, `sleep.rs:272-298`); the hostile tar entries
(`archive.rs:730`); the recipe refusing option-like package names
(`recipe.rs:271-295`).

## Checked and found sound

- **Request signing.** The SigV4 code reproduces AWS's published examples
  (header form and presigned form). A presigned URL binds the method, the
  encoded path (bucket and key), the signed query (including
  `X-Amz-Expires`, clamped to 1 second to 7 days) and the host; the fake
  refuses a URL changed in any of those. Keys are built only from database
  ids and a digest checked as 64 lower-case hex characters
  (`nanode-proto/src/capsule.rs:31-41`), so no key can contain `/`, `..` or
  encoding tricks. Lifetimes are 15 minutes (PUT) and 30 minutes (GET).
- **Where URLs and the secret key go.** `S3Store`'s `Debug` omits the secret;
  storage errors carry the status and S3's error `Code` only, never the
  message; transport errors are stripped of their URL, in the control plane
  (`s3.rs:210-235`) and in the daemon (`transfer.rs:94`, `140`). URLs are
  `Secret` (redacted in `Debug`), are not in any event (`capsule.written` and
  `thread.restored` carry numbers only), and the `welcome` with a restore
  plan is not stored. The exception is finding 4.
- **Ids from the token's row.** Thread, user and generation come from the
  admitted token and the thread row (`daemon_ws.rs:132-200`); the capsule
  service re-reads the thread's owner under the lock; `commit` refuses a
  manifest naming another thread; verify, restore and delete build keys from
  database rows; `delete_all` lists `capsules/{user}/{thread}/` with its
  trailing slash.
- **Manifest content.** `n` is assigned by the control plane, `total_bytes`
  recomputed from storage, sizes taken from HEAD and compared, unknown fields
  dropped when the manifest is re-serialised, and no URL in a manifest is
  fetched by the control plane. The marks it carries (`last_input_seq`,
  `at_seq`) only affect the thread that wrote it.
- **Lifecycle.** `restore.done` is applied only for the connection's
  generation with a restore pending (`store/lifecycle.rs:698-716`); a failed
  restore is acted on only in `waking` at that generation (`793-814`);
  `DELETE` checks ownership and bumps the generation; every move is a
  compare-and-swap; machines are destroyed by the thread's own rows or its
  own key label; the sweep destroys only machines whose row is unknown,
  destroyed, of an older generation, or whose thread should have none. The
  cron endpoints refuse everything when no secret is set and compare in
  constant time.
- **The daemon's restorer and writer.** Everything that reads, packs,
  unpacks or writes the agent's files, and every git command, runs as the
  agent user through `setpriv` (`agentop.rs`, `git.rs:59-77`); root handles
  only its own files under `$NANODE_HOME/capsule` (mode 0700). Downloads are
  checked for size and SHA-256 before use. The session file name from a
  capsule must be a plain `*.jsonl` name. Manifest values are checked before
  git sees them: commit ids are hex of length 40 or 64, branch names exclude
  options and ref syntax, repository paths are plain relative with no `.git`,
  a remote may not start with `-`, and `clone` takes `--`. Git runs with
  `core.hooksPath=/dev/null`, `core.fsmonitor=false` and
  `protocol.ext.allow=never`; a bundle carries no configuration, and the
  restore never runs a checkout with submodules. Filters and drivers named
  by `.gitattributes` could only run as the agent. Unpacking refuses absolute
  paths, `..`, devices, FIFOs, hard links, entries in `.git` or (for loose
  files) inside a repository, never writes through a symbolic link on the
  path (checked per component, then create-new and rename over), masks modes
  to `0o777`, and caps the bytes written. The recipe runs as the agent with
  `--` before package names and refuses names starting with `-`. Packing
  stores symbolic links as links, applies the deny list, and cannot read the
  daemon's token files (0600, root). The writer never reads environment
  variables; the session log is redacted with the daemon's tokens.
- **Phase 1 regressions.** Finding 2 of phase 1 (root writing in
  agent-owned directories) is fixed (`agentfs`, `Runner::give` with
  `lchown`) and the capsule code follows the same rule; finding 9 (privilege
  drop) is fixed (`users.rs`: fatal without an agent user, `setpriv` by
  absolute path, no-new-privs, no capabilities). Phase 3's migrations add no
  table, and the columns they add to `threads` are the owner's own.
- **The fake S3.** It is as strict as S3 where it matters to a client bug:
  method, path, query and signed headers in the signature, expiry and skew,
  unsigned `x-amz-*` headers refused, a header-signed body checked against
  its hash. Its one laxness (a PUT without `Content-Length`) is Supabase's.

## Not reviewed

- The production store's own behaviour: whether Supabase Storage's S3
  endpoint refuses unsigned `x-amz-*` headers on presigned requests (finding
  6), its global object size limit, and whether the bucket is private with no
  `storage.objects` policy granting `authenticated` or `anon` access. No
  migration creates the bucket or checks that; every Nanode user holds a
  Supabase session token, so a public bucket or a permissive policy would
  expose every capsule through Supabase's own storage API. Worth a migration
  or a start-up check.
- Whether a sandbox can change its own provider labels (the sweep and
  `machines_by_key` trust them), and whether it can reach the provider's
  toolbox (decision 0015, open since phase 1).
- How Pi parses a session log restored from a capsule written by a hostile
  earlier generation (it runs as the agent, so the reach is the agent's).
- `crates/nanode-e2e`, the extension beyond `record_setup_step`, and the cost
  of verifying large capsules.
