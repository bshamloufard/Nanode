# 0013 Outcomes of the phase 0 contract reviews

Date: 2026-12-03. Status: provisional.

Five independent reviewers each attacked one contract. This records what was
adopted and what was deliberately left. The contracts in `docs/contracts/`
are the result; where this file and a contract disagree, the contract wins.

## Adopted

### Events and streaming

1. **Deltas never outrun their item.** The control plane forwards a delta
   only after it has fanned out that item's `item.started`, flushes pending
   deltas before `item.completed`, drops deltas that arrive after it, and
   sends a subscriber no delta before that thread's `caught_up`.
2. **Subscribe order.** Register the live listener, read from Postgres,
   then drain the buffer skipping what was replayed. The snapshot of
   unfinished items moves from `baseline` to `caught_up` and is taken at
   that `seq`. `item.started` never clears text a client already holds.
3. **Deltas can rewind.** A delta whose `offset` is at or below the length
   held truncates to `offset` and appends; a larger offset is a gap and is
   ignored. After every `welcome` the daemon sends an offset-0 delta with
   the full text of each open item, which repairs every viewer.
4. **Streaming windows.** For `tool_output` the control plane holds only the
   last 32 KiB. A snapshot of an open item is `{text, text_offset}`, where
   `text_offset` counts the characters before `text`. Cuts fall on character
   boundaries.
5. **The daemon may append only** `turn.*`, `item.*`, `input.consumed`,
   `input.cancelled`, `context.compacted`, `notice`, `terminal.*` and
   `desktop.state`. The control plane checks `turn_id` against the open
   turn. Anything else closes the socket with 4400.
6. **New events.** `input.consumed {input_seq}` when the harness takes a
   queued or steered message into its context; `input.cancelled
   {input_seqs, reason}` when an abort drops queued messages.
7. **Message modes are `queue` (default) and `steer`.** `queue` starts a
   turn when the agent is idle and otherwise waits until it would stop;
   with Pi that happens inside the same run, so it is the same Nanode turn.
   The earlier `prompt` and `follow_up` are gone.
8. **Approvals** carry an optional `item_id`; exactly one
   `approval.resolved` per approval; a second decision is refused.
9. **`last_activity_at`** moves only on inputs and daemon events, so
   housekeeping does not reorder the thread list.
10. **Usage per turn.** The daemon's forwarder tags each model call with the
    turn. The ledger records it. When `turn.completed` arrives the control
    plane waits (up to 5 seconds) for that thread's in-flight proxy calls,
    then writes the ledger's sum as `usage` and keeps the daemon's own
    figures as `harness_usage`.
11. **Unknown enum values** must be accepted by readers. Every item has a
    `title`, so an unknown kind renders as a generic step. Optional fields
    are omitted, never null. A client that sees a `seq` gap resubscribes.
    The control plane clamps a daemon `ts` that is in the future to the
    commit time.
12. **One control-plane instance.** Fan-out is an in-memory queue per
    thread. Running more than one instance needs a design change and is out
    of scope; the contract says so.

### Inputs

13. **The daemon is the authority on what it has taken.** `hello` states
    `last_input_seq`, the highest input the harness has persisted
    (consumed) or that was cancelled. The control plane resends every input
    above it; the daemon drops ones it already holds in its queue. After a
    restore the mark is the manifest's. `threads.delivered_input_seq`
    mirrors the mark and is used only to decide whether a thread has
    pending inputs.
14. **Always `prompt` with a streaming behaviour.** The daemon never guesses
    idle or busy; Pi's `disposition` decides whether a run started.
    `handled` (no run) produces a `notice`. A leading `/` in a Nanode input
    is escaped so it cannot run a harness command.

### Daemon protocol and security

15. **Git goes through the control plane.** A repository-scoped GitHub token
    cannot be limited to branches, so handing one to the sandbox would make
    "pushing to the default branch needs approval" unenforceable. Instead
    the control plane serves a git smart-HTTP proxy at
    `/v1/git/github/{owner}/{repo}.git`. The sandbox authenticates to it
    with its thread token; the proxy checks the repository is attached to
    the thread, reads the ref updates at the head of a push, refuses an
    update to the default branch without a matching approval, adds the
    GitHub token, and streams through. **No GitHub token ever enters the
    sandbox.** `git.credential` now returns the thread's own credential for
    the proxy. The extension's push hook is for a good error message only.
16. **Daemon requests are idempotent.** Each carries a `key`; the control
    plane stores the result per thread and key for 24 hours and replays it.
17. **`welcome` carries what the daemon missed:** `closed_turn_id` (the
    daemon aborts that run and drops its buffered events), resolutions of
    open approvals, and a pending abort.
18. **A `hello` with a new `boot_id` closes any open turn first.**
19. **Offline limits.** The daemon aborts its open turn after 90 seconds
    without the control plane. The control plane declares the daemon lost
    after 120 seconds. Events for a turn already closed are acknowledged and
    dropped. The audit gap this leaves is bounded by those 90 seconds.
20. **Tokens.** The session token rotates on every connect and the old one
    is revoked; reuse of a revoked token bumps the sandbox generation. The
    control plane accepts daemon connections and proxy calls only while the
    thread is `waking`, `active` or `pausing`. The forwarder serves only the
    model routes, refuses any request with an `Origin` header, and waits for
    a fresh token instead of passing on a 401.
21. **Secrets are redacted on the way out.** The daemon replaces exact
    secret values in events, deltas and the capsule copy of the session
    log. This is best effort and the contract says so.
22. **Approvals from Pi** use no Pi-side timeout; the daemon cancels the
    approval if the run is aborted. The approval's `kind` travels in the
    request.
23. **Bash output that stops being a prefix** of what was sent ends deltas
    for that item; `item.completed` carries the final text.
24. **Quotas.** Per-thread limits on artifact size, capsule size, event
    rate and request rate; error `quota_exceeded`.

### Capsule

25. **Always bundle.** `pushed` is informational; restore fetches from the
    bundle first, so a deleted or force-moved remote branch cannot break a
    restore.
26. **Work in progress is two commits, not a patch:** `refs/nanode/wip-index`
    (the index) and `refs/nanode/wip-worktree` (tracked files as they are on
    disk), carried in the bundle. This keeps binary files, modes and the
    staged and unstaged split.
27. **Defined edge cases:** `base_commit` is the merge base with the remote
    base branch; detached HEAD, no remote, and files outside any repository
    are captured; stashes, other local branches, submodule contents, LFS
    objects and ignored files are not, and are listed in `omitted`.
    Unpacking refuses absolute paths, `..`, devices, sockets and FIFOs and
    never writes through a symlink. `.env` files are not captured; a
    restore posts a `notice` naming them.
28. **Blob bookkeeping in Postgres** (`capsule_blobs`). `capsule.begin`
    answers from it. The sweep deletes only blobs unreferenced for 24 hours.
    Commit and sweep take a per-thread advisory lock.
29. **Manifest validation.** The control plane assigns `n`; checks
    `thread_id`, blob reference format, sizes from storage (not from the
    manifest), per-blob and per-thread caps; never fetches a URL from a
    manifest. Signed upload URLs are bound to one key.
30. **Verify before destroy.** Archiving streams every blob not yet verified
    and checks its SHA-256 before the sandbox is destroyed. A restore that
    fails on manifest n tries n−1.
31. **`restore.done` comes before the environment recipe.** Workspace and
    session first, then `restore.done`, then the recipe in the background
    under per-step timeouts, as the agent's user.
32. **Writes finish.** Once a capsule write has started it completes in the
    background; one at a time. Besides end of turn and before pause, a
    capsule is written every 10 minutes during a long turn.
33. **A failed pause capsule does not block pausing.** The thread pauses
    with `capsule_stale` set; archiving a stale thread first resumes it and
    writes a capsule.

### Lifecycle and data model

34. **No stranded messages.** After any move into `warm`, `cold` or
    `failed` the writer re-checks for pending inputs; the reaper's first
    step wakes any sleeping thread that has them.
35. **The cap is enforced under a per-user lock**, so simultaneous wakes
    cannot exceed it.
36. **Sandbox rows are written before the provider is called.** A re-drive
    destroys earlier generations before it creates a new one. Entering
    `failed` destroys every sandbox the thread has. The sweep runs hourly,
    skips machines younger than the create deadline, and also destroys
    running machines whose thread should have none.
37. **Turns cannot run forever.** `max_turn_secs` (default 2 hours) and a
    15-minute no-event abort.
38. **Deleting a thread is a state**, `deleting`, driven by the reaper:
    destroy sandboxes, delete storage, then rows. The usage ledger keeps
    its rows with the thread reference cleared, so deleting a thread does
    not erase spend.
39. **Row-level security.** Clients can read `threads`, `events`,
    `artifacts`, `approvals`, `usage_ledger`, `user_settings` and `devices`
    rows they own. Everything else is closed to clients. Clients write
    nothing directly; settings go through the API, which validates ranges.

### Sandbox provider

40. **`create` makes a machine and nothing else;** `start_daemon(ref, boot)`
    starts the daemon and is idempotent. `create` is idempotent through a
    vendor-enforced unique name where one exists, and through the
    `sandboxes` row written first where not.
41. **`resume` reports what happened:** `Memory` (processes survived) or
    `Restarted` (the machine cold-booted and the daemon was started again),
    or `NotFound`. It always delivers a fresh boot token.
42. **The boot token travels in a file,** never in the create environment,
    labels or a command line: the adapter writes it to a path on tmpfs and
    the daemon reads it, deletes it and scrubs its environment before it
    starts anything. On a 4401 the daemon re-reads that path, which is how a
    VM paused longer than its session token gets back in.
43. **Richer types:** states `Stopped`, `Lost` and `Error {recoverable}`;
    `exec` with argv, timeout and user, which never resumes a machine;
    `expose_port` and `revoke` in place of `live_view`; a named size class;
    per-resource, per-state rates; an optional region; a resource pool in
    place of a concurrency count; `max_run` for vendors that cap run time.
44. **The local provider** stops and continues the whole process group and
    has a fault mode that loses a paused machine.
45. **The provider check** also proves: the daemon can dial the control
    plane from inside (where tier egress limits bite), vendor timers read
    back as off, stop and start restarts the daemon, resuming a destroyed
    machine is `NotFound`, two concurrent creates make one machine, and it
    reports wake times.

### Client protocol

46. **The client names the thread** (`id` in `POST /v1/threads`), which
    makes creation idempotent. The idempotency rule of every mutating call
    is written down.
47. **History pages backwards** (`before_seq`), and `subscribe` can start
    from the latest event.
48. **`thread.patch` carries the whole thread and a `rev`;** apply only a
    newer `rev`. Threads have `last_read_seq`.
49. **Push is per device.** The socket names its device and states
    foreground or background; a push is skipped only for a device whose own
    socket is in the foreground on that thread. An APNs token belongs to
    one user at a time.
50. **Socket details:** `auth` is answered; the upgrade always completes and
    a bad token is a 4401 close; a new socket from the same device replaces
    the old; terminal channel numbers are never reused on a socket and
    `term.attached` precedes output; a published list of error codes;
    another user's thread is 404.
51. **Added endpoints:** `GET /v1/models`, `PUT /v1/threads/{id}/read`,
    `GET /v1/github/install-url`. `Thread.queued` becomes
    `waiting_for_slot`. Cost fields share one naming scheme.
52. **Live view:** the POST starts the desktop and returns a provider-signed
    URL with `kind` (`novnc_page` or `vnc_websocket`) and an expiry; the
    client asks again when it expires.

## Left for later, on purpose

- **Account deletion** (`DELETE /v1/me`). Needed for an App Store release,
  which is out of scope. Listed in the iOS handoff.
- **Tunnelling VNC through the daemon socket.** The provider's signed port
  URL is the plan's choice; it is the vendor's authenticated proxy, not an
  inbound port of Nanode's.
- **Clock-skew simulation in the local provider.** The daemon reconnects
  when it sees a wall-clock jump; proving it against a frozen VM waits for
  a real provider.
- **A provider-check soak** (pause for ten minutes, p50 and p95 over ten
  runs). The check prints timings for one run; statistics wait for real
  use.
- **Event retention.** Events are kept forever for now.
- **Multiple repositories per thread.** The capsule format allows a list;
  the product creates one.
