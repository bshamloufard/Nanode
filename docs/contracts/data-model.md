# Data model and lifecycle

Postgres is the only durable state the control plane has. Object storage
holds capsule and artifact bytes; Postgres holds the pointers to them.

The schema lives in `supabase/migrations/` and is applied by the control
plane's migrator and by the Supabase CLI alike. This document is the intent;
the migrations are the fact.

## Tables

Row-level security is on for every table. A signed-in user may **read** their
own rows (`user_id` = their `sub`) of `threads`, `events`, `artifacts`,
`approvals`, `usage_ledger`, `user_settings` and `devices`, each of which has
a `user_id` column. Every other table is closed to clients: no policy, no
grant to `anon` or `authenticated`. Clients write nothing directly; settings,
devices and everything else change through the control plane's API, which
validates them. The control plane connects with a role that bypasses
row-level security and is the only writer. The table that records which
migrations ran (`_sqlx_migrations`, which the control plane makes in
`public` itself) is closed the same way; a Supabase project would
otherwise grant it to both roles like any new table. A test takes each
role as Supabase's Data API does and proves all of this for every table.

Deleting a user deletes their rows in every table, except `usage_ledger`,
which keeps the rows, so spend is kept, and sets their `user_id` to null.
The `user_id` of `user_settings`, `devices`, `live_activities`, `user_secrets`,
`model_accounts`, `chatgpt_hosts`, `chatgpt_sign_ins`,
`github_links`, `github_installations`, `github_installation_repos`,
`github_link_attempts` and `usage_ledger` is a foreign key to `auth.users`.
`threads.user_id` is not: a trigger checks it names a user when a thread is
made. When a user is deleted in `auth.users` by anything other than the
last step of Deleting an account (an operator in the sign-in provider's
dashboard, say), a trigger there records the account deletion (a row in
`account_deletions`) and moves the user's threads to `deleting`; it does
not delete them, so the control plane still destroys their machines and
stored objects, in that order. Tables whose
rows belong to a thread (`events`, `client_messages`, `artifacts`,
`approvals` and the rest) are removed with the thread and carry no key to
`auth.users` of their own. The rule behind both: a transaction that holds a
thread's row must never then need its user's row, or it can deadlock with
the user's deletion, which takes them in the other order. A foreign key on
`threads` broke it, because Postgres checks the key again on a second
update of the same row in one transaction (a state move, then an event
append) and so locked the user's row.

| Table | One row per | Key columns |
|---|---|---|
| `user_settings` | user | `user_id`, `idle_to_warm_secs` (300), `warm_to_cold_secs` (259200), `max_active_threads` (5), `max_turn_secs` (7200), `thread_budget_usd_micros` (0), `monthly_budget_usd_micros` (0), `default_model`, `notify` |
| `threads` | thread | `id` (chosen by the client), `user_id`, `title`, `repo` (json), `model`, `harness` (`pi` or `claude_code`, default `pi`; chosen by the model's provider at creation and never changed, `pi` for rows from before decision 0032; client-protocol.md, `Thread.harness`), `effort` (null for the model's default), `next_model`, `next_effort` (a change of model asked while the thread was busy; see Model changes), `state`, `state_since`, `state_deadline`, `rev`, `generation`, `waiting_for_slot_at`, `capsule_stale`, `capsule_failures`, `capsule_retry_at`, `capsule_incomplete_n`, `resume_failures`, `resume_retry_at`, `capacity_failures`, `capacity_retry_at`, `capacity_since`, `busy_noticed`, `budget_notice`, `budget_notice_month`, `last_seq`, `last_read_seq`, `delivered_input_seq`, `last_activity_at`, `last_used_at`, `open_turn_id`, `open_turn_for_input`, `turn_started_at`, `last_daemon_output_at`, `pending_abort`, `daemon_boot_id`, `acked_event_n`, `sandbox_id`, `capsule_n`, `archived_at`, `created_at`, `parent_thread_id` (null, or the thread whose agent started this one), `spawned` (made by `thread.start`; never cleared), `spawn_count` (threads this one started since its last user message), usage totals (the `Usage` fields of client-protocol.md) |
| `events` | durable event | `(thread_id, seq)` primary key, `user_id`, `ts`, `type`, `turn_id`, `data` (json), `boot_id`, `boot_n`; unique `(thread_id, boot_id, boot_n)` when `boot_id` is set |
| `client_messages` | accepted client message | `(user_id, client_msg_id)` primary key, `thread_id`, `seq`. Makes resends idempotent. |
| `daemon_requests` | daemon request answered | `(thread_id, key)` primary key, `method`, `result` (json), `created_at`. Makes daemon requests idempotent; rows older than 24 hours are deleted by the sweep. |
| `sandboxes` | sandbox ever created | `id`, `thread_id`, `generation`, `key` (unique), `provider`, `provider_ref` (empty until `create` returns), `state`, `size`, `created_at`, `paused_at`, `destroyed_at`, `last_seen_at`, `boot_jti`, `boot_used_at`, `session_jti` |
| `capsules` | committed capsule | `(thread_id, n)` primary key, `manifest` (json), `at_seq`, `bytes`, `created_at` |
| `capsule_orphans` | storage object to delete | `key` primary key, `since`; no foreign key (the thread may be gone) |
| `capsule_blobs` | stored capsule blob | `(thread_id, sha256)` primary key, `bytes` (as storage reports it; empty until the first commit that uses it), `claimed_bytes` (the size `capsule.begin` was told, while `bytes` is empty), `created_at`, `verified_at`, `unreferenced_since` |
| `artifacts` | artifact | `id`, `thread_id`, `user_id`, `kind`, `title`, `mime`, `bytes`, `duration_ms`, `url` (for things stored elsewhere), `stored` (the bytes are in Nanode's storage), `pending` (begun, not yet committed), `seq` (of its `artifact.created`; empty while pending), `expires_at`, `bytes_deleted_at`, `created_at`. The object's key is derived from the row (`artifacts/{user_id}/{thread_id}/{id}`) and never stored, since the owner can read these rows. |
| `storage_recounts` | thread whose stored bytes must be counted again | `thread_id` primary key, `since`. Written by the sweep in the transaction that expires artifacts; removed in the transaction that writes the storage meter's row, so a recount that fails is done by a later sweep. |
| `approvals` | approval request | `id`, `thread_id`, `user_id`, `turn_id`, `item_id`, `kind`, `summary`, `details`, `decision` (empty while pending), `resolved_by`, `requested_seq`, `expires_at`, `resolved_at`, `used_at` (when an approved `push_default_branch` authorised its one push) |
| `usage_ledger` | metered amount | `id`, `user_id` (cleared when the user is deleted), `thread_id` (cleared when the thread is deleted), `turn_id`, `kind` (`model`, `sandbox`, `storage`), quantity fields, `cost_usd_micros`, `ts` (for a sandbox row, the start of its span), `sandbox_id`, `span_from`, `span_bytes`, `estimated` (a model call cut short, charged by estimate), `paid_by` (a `model` row: `user_key` for the user's own API key, `plan` for the user's ChatGPT plan, which costs 0; decisions 0031 and 0033. Null for sandbox and storage rows, and for model rows from before model accounts. A ChatGPT plan's call made again on the user's key writes two rows, `plan` then `user_key`), `meta` |
| `devices` | client device | `(user_id, device_id)` primary key, `apns_token` (unique across all rows, empty when none), `environment`, `bundle_id`, `updated_at`, `disabled_at` |
| `live_activities` | Live Activity a device shows | `(user_id, device_id)` primary key (no row in `devices` is needed), `token` (its own push token, unique across all rows), `key_ciphertext`, `key_nonce`, `key_version` (the key its news is sealed with, sealed as `user_secrets` values are, with associated data of its own), `environment`, `bundle_id`, `started_at`, `updates` (how many it was sent), `updated_at`. Removed when the activity is over (client-protocol.md, Live Activities) |
| `user_secrets` | user secret | `(user_id, name)` primary key, `ciphertext`, `nonce`, `key_version`, `updated_at`. The value is encrypted with AES-256-GCM under the key `key_version` names, with a nonce made for each write and the user id and name as associated data, so a row copied to another user or name does not decrypt. |
| `model_accounts` | user's own account with a model provider (decisions 0031, 0032 and 0033; client-protocol.md, Model accounts) | `(user_id, provider, kind)` primary key: a user may hold a provider's plan and an API key at once. `provider` (`anthropic`, `openai`), `kind` (`api_key`; or the provider's plan: `chatgpt` for OpenAI, `claude_plan` for Anthropic), `label` (a key's or a Claude plan token's first characters and last four, or the ChatGPT account's email), `plan`, `status` (`ok`, `needs_sign_in`, or for a plan only `limited`: the provider said it is used up), `resets_at` (when a `limited` plan resets; a past one reads as `ok`), `connected_at` (to the millisecond: a Claude plan's report names it), `ciphertext`, `nonce`, `key_version`, and for `chatgpt`: `client_id` (the one OpenAI issued, which the tokens belong to), `access_expires_at`, `refresh_not_before`. The credential (the key, the Claude plan's setup token, or a JSON object with the ChatGPT access and refresh tokens) is sealed as `user_secrets` values are, with associated data that starts `nanode/model_accounts/v1` and names the user, the provider and the kind, so a plan does not open as the same user's key or the reverse. A ChatGPT refresh takes the row's lock (`FOR UPDATE`) and reads the row again under it, so one user's refresh token is used once: OpenAI rotates it and refuses one used twice. A refresh leaves `status` as it is, so a `limited` plan stays so until it resets; a token OpenAI refuses is marked for refreshing whatever the status but `needs_sign_in`. A plan marked `limited` again keeps the later of the two reset times. The proxy marks a plan `limited`, or an account `needs_sign_in`, only if its `nonce` is still the one the call ran on: a sign-in made since is not marked for the old one. A Claude plan is marked only by the daemon's `claude_plan.report`, for the `connected_at` it names, and its token is opened only for `claude_plan.get` from the user's own Claude Code thread (daemon-protocol.md, Claude plan). |
| `chatgpt_hosts` | user's control plane as OpenAI's "agent host" | `user_id` primary key, `host_id` (`urn:uuid:` and a version-4 UUID, made before the first sign-in). Kept when the user disconnects, so a later sign-in names the same host. The client id OpenAI issues is not kept here: it belongs to the ChatGPT account that registered it (its user and workspace), so it lives only with that account's sign-in, in `model_accounts.client_id`, and goes when it is disconnected. |
| `chatgpt_sign_ins` | ChatGPT sign-in waiting for its finish | `state_hash` (SHA-256 of `state`) primary key, `user_id`, `verifier_ciphertext`, `verifier_nonce`, `key_version` (the PKCE verifier, sealed), `oidc_nonce`, `redirect_uri`, `client_id` (the one the authorization request named), `expires_at` (10 minutes), `used_at`. Used at most once, by its own user, before it expires; the sweep deletes rows an hour past `expires_at`. |
| `github_links` | user who linked a GitHub account | `user_id` primary key, `github_user_id`, `github_login`, `linked_at`. One GitHub account per user. |
| `github_installations` | GitHub App installation a user reaches | `(installation_id, user_id)` primary key, `account_login`. Several users may reach one installation. |
| `github_installation_repos` | repository a user may use | `(user_id, installation_id, repo_id)` primary key, `full_name` (looked up without regard to case). A thread may use a repository only when it has a row here for the thread's user, the installation GitHub reports for the repository is that row's, and GitHub says the linked account can still push to it (client-protocol.md, Linking GitHub). That the App is installed on the repository is not enough. Rows are written only by the linking flow, all of a user's at once. |
| `account_deletions` | account being deleted, or deleted lately | `user_id` primary key (no foreign key: the row must outlive the user's other rows and may outlive the sign-in user), `requested_at`, `completed_at` (null until the last step is done). The sweep deletes a row 7 days after `completed_at`: an access token issued before then must be dead by the time the row goes, and 7 days is the longest life Supabase lets a project give its access tokens. |
| `github_link_attempts` | linking started | `state_hash` primary key (SHA-256 of the `state` in the URL), `user_id`, `expires_at`, `used_at`; and once GitHub has answered: `code_hash` (SHA-256 of the link code the page shows), `github_user_id`, `github_login`, `found` (json: the installations and repositories read). Neither `state` nor the link code is stored. Rows are deleted by the sweep an hour after `expires_at`. |
| `thread_watches` | branch a thread cares about | `(thread_id, repo_full_name, branch)` primary key (`repo_full_name` spelled as the linked repository is in `github_installation_repos`), `pr_number`, `head_sha`, `head_at` (when GitHub answered the push that set `head_sha`: a watch only moves forward in that order), `ci_failures` (CI failures since the user's last message), `updated_at`. At most 20 per thread (webhooks.md, Watches). |
| `webhook_deliveries` | webhook received | `(source, delivery_id)` primary key, `event`, `received_at`, `work` (json: what is left to do after the answer, empty when nothing), `processed_at`. Makes webhooks idempotent. The scheduler takes up rows with `work` and no `processed_at` that are over a minute old. Rows are deleted by the sweep after 7 days. The body of a delivery is not stored. |

Notes on `threads`:

- `rev` is bumped by every update that changes a field of the client's
  `Thread`, in the same statement.
- `last_activity_at` moves only when an input is appended or the daemon
  appends an event. `last_used_at` is the idle clock: it moves when an input
  is appended, when a turn that served an input ends (`turn.completed`), on
  terminal traffic (at most once a minute), on live-view and
  desktop-control requests (the request, not what passes through the
  live view afterwards) and on desktop keepalives, which the control plane
  takes only while the user holds control of an open live view. Other
  daemon events and daemon reports (`status`, deltas) do not move it.
  Moving it with no turn open moves the client's `pauses_at`, so `rev`
  too.
- No index holds `last_activity_at`, `rev` or `last_seq`. Every event moves
  them, and an update that touches no indexed column writes no index entry
  (`threads` keeps room on its pages for this, `fillfactor`). A user's
  threads are found by `user_id` and sorted.
- The client's `pauses_at` and `shuts_down_at` are not stored: they are
  worked out from the row and the user's settings, by the reaper's rules
  (`GREATEST(last_used_at, state_since) + idle_to_warm_secs` while
  `active` with no turn open; `state_since + warm_to_cold_secs` while
  `warm`, unless the machine holds unsaved work). The SQL functions
  `user_idle_to_warm_secs(user_id)` and `user_warm_to_cold_secs(user_id)`
  are the one place both read the settings from, with their defaults.
  Changing either setting bumps `rev` on the user's threads it moves.
- `open_turn_for_input` is set while the open turn serves an input: its
  `turn.started` named an input still owed a turn, or it took one in
  (`input.consumed`). Only such a turn moves the idle clock when it ends.
- `open_turn_id` and `turn_started_at` are set by `turn.started` and
  cleared by `turn.completed`. `last_daemon_output_at` moves on every event
  or delta the daemon sends for the open turn, and on a `status` whose
  `last_activity_at` has moved. Together they drive the turn
  limits.
- `pending_abort` holds the reason and `through_input_seq` of an abort of
  the open turn, for the next `welcome`. It is written only while that turn
  is still open (under the thread's lock), and `turn.started` and
  `turn.completed` clear it. `abort_requested_at` is when the abort reached
  a daemon, live or in a `welcome`; the 60 seconds of the abort grace count
  from it.
- `daemon_boot_id` and `acked_event_n` are the last daemon boot seen and the
  highest `n` taken from it.
- `delivered_input_seq` mirrors the daemon's input mark (from `status`,
  `restore.done` and each committed manifest). It is used only to decide
  whether the thread has inputs waiting. A daemon's report never moves it
  backwards, nor past the newest input.
- `capsule_stale` is set when a pause went ahead without a fresh capsule,
  or the latest capsule did not verify, and cleared by the next committed
  capsule. A `skipped` answer to `capsule.write` clears nothing.
- `capsule_failures` counts the capsule attempts that failed since the last
  committed capsule, and `capsule_retry_at` is when a stale `warm` thread
  may next be woken to write one (Archiving destroys nothing unverified).
  The next committed capsule clears both.
- `capsule_incomplete_n` is the capsule archiving found incomplete. While
  it equals `capsule_n` the thread is not archived.
- `resume_failures` counts the failed resumes of a paused machine that
  holds unsaved work, and `resume_retry_at` is when the next may start
  (Rules, Waking prefers the cheapest path). Both are cleared when the
  thread is next `active`.
- `parent_thread_id` (`uuid null`) is set when a thread is made for
  `thread.start` or with `parent_thread_id` in `POST /v1/threads`. It
  names a thread of the same user that exists, but by triggers, not a
  foreign key, for the reason `user_id` has none (a foreign key re-checked
  on each update of the child would lock the parent's row and deadlock
  with its deletion): a row written with a parent that does not exist, or
  is another user's, gets null (`POST /v1/threads` then creates nothing
  and answers 404). Deleting a thread clears its children's
  `parent_thread_id` and moves their `rev` in the same transaction, and the
  control plane sends each a `thread.patch`; a trigger does the same for a
  deletion made any other way. Clearing the link changes nothing else (a
  model change waiting for the thread to be idle is not applied by it). An
  index on it serves "the threads of this parent".
- `spawned` (`boolean not null default false`) is set when `thread.start`
  makes the thread and never cleared. A thread that is `spawned` or has a
  `parent_thread_id` cannot start another (daemon-protocol.md, Starting a
  thread), nor be named as a parent in `POST /v1/threads`; `spawned` keeps
  that true once the parent is deleted and the link is gone.
- `spawn_count` (`integer not null default 0`) counts the threads this
  thread started with `thread.start` since its last user message. It is
  reset to 0 in the transaction that appends a `message.user`;
  `thread.start` is refused at 4 (a setting of the control plane).
- `capacity_since` is when the current run of `Capacity` answers began,
  `capacity_failures` how many there were, and `capacity_retry_at` when the
  next try may start (Thread lifecycle). All three are cleared when the
  thread is next `active`, `failed` or `deleting`.

Notes on `capsule_blobs`: `capsule.begin` answers from this table, inserting
a row, with `unreferenced_since` set to now, for each named blob that has
none, which gives a write in progress a day to commit it. It never moves
`unreferenced_since` on a row that exists, so naming a blob again does not
keep it from the sweep. It records the claimed size on every named row
whose `bytes` is empty, and refuses (`quota_exceeded`) when the thread's
claimed sizes with `bytes` empty would pass the per-capsule cap.
`capsule.commit` fills `bytes` from storage and clears
`unreferenced_since` for every blob the new manifest refers to, and sets it
for blobs only the dropped manifest referred to. `verified_at` is set when
archiving has checked the blob's SHA-256.

### Appending an event

One statement does both halves, so they commit together or not at all:

1. `UPDATE threads SET last_seq = last_seq + 1, rev = rev + 1, …
   WHERE id = $1 RETURNING last_seq`. The row lock is what makes `seq`
   gapless and ordered. The same statement moves `last_activity_at` for an
   input or a daemon event, and for a daemon event requires
   `daemon_boot_id = $boot AND acked_event_n = $n - 1` and sets
   `acked_event_n = $n`; zero rows updated means a resend, and the earlier
   result is returned.
2. `INSERT INTO events (thread_id, seq, …)` from the row that returned, with
   a daemon `ts` later than the transaction's time replaced by that time.

It runs inside a transaction when other rows change with it: a message's
`client_msg_id`, or the approvals that a `turn.completed` cancels. On its
own it is the transaction, and the event counts as committed when Postgres
has confirmed the statement.

Most daemon events are ones that the row alone decides on: a type allowed
in the open turn that neither opens nor ends a turn nor settles an input.
For these the update also requires the connection's `generation`, a state
that admits a daemon, and the event's turn to be the open one, so nothing is
read first. When it updates no row, the thread and the log are read, and the
event is appended, dropped or refused by the rules of events.md.

A daemon event for a turn already closed only advances `acked_event_n`.

Fan-out to sockets happens after commit, in `seq` order, from a per-thread
in-memory queue in the control plane (one control-plane instance; see the
contracts README).

### Inputs

Inputs are not a table. An input is a `message.user` or `trigger.received`
event. A thread **has pending inputs** when an input event has a `seq` above
`delivered_input_seq`; they are what "queued while a thread wakes" means.

### Model changes

`model` and `effort` are what the thread runs on now: the model proxy
allows only `model` and sets `effort` (client-protocol.md, Changing the
model), and `welcome.config.model` is `model`. A change the user asks for
is written to `next_model` and `next_effort`, and a trigger on `threads`
moves them into `model` and `effort` (clearing them) on the first write of
the row that finds the thread **idle**: no `open_turn_id` and no pending
inputs, or a state with no machine running (`warm`, `archiving`, `cold`,
`failed`). A thread idle when the change is asked takes it in that same
write. Every write that can end a turn or settle an input writes the row,
so the change is never later than the thread's first idle moment. Since
no turn is open and no input is owed, no model call can be under way
when `model` changes; the daemon learns the new model before the next
input (daemon-protocol.md, `config`). The client sees `next_model` and
`next_effort` while they are set, else `model` and `effort`.

## Thread lifecycle

```
            message, trigger, terminal             daemon connected, restore done
   cold ───────────────────────────────▶ waking ───────────────────────────────▶ active
     ▲                                     ▲                                        │
     │ capsule verified,                   │ message, trigger, terminal            │ idle for idle_to_warm_secs,
     │ sandbox destroyed                   │                                        │ no turn open; or the user's pause
     │                                     │                                        ▼
 archiving ◀──────────────────────────── warm ◀──────────────────────────────── pausing
              warm for warm_to_cold_secs          capsule written (or capsule_stale), sandbox paused

   any state ── DELETE ──▶ deleting ──▶ (rows gone)        a transition failing too often ──▶ failed
```

| State | Sandbox | Meaning |
|---|---|---|
| `cold` | none | Only the capsule exists. A new thread starts here with no capsule. |
| `waking` | being created or resumed | Inputs wait. |
| `active` | running, daemon connected | Compute is being paid for. |
| `pausing` | running | The final capsule is being written, then the provider pauses the VM. |
| `warm` | paused | Disk only. |
| `archiving` | paused, being destroyed | The latest capsule is verified, then the VM is destroyed. |
| `failed` | none (or a kept paused VM) | A transition failed more times than allowed. Every sandbox of the thread was destroyed on entry, except a paused VM kept because it holds unsaved work (Rules). A new message retries from `cold`, or resumes the kept VM. |
| `deleting` | being destroyed | The thread is being removed (below). |

A thread **holds a slot** while it is `waking`, `active` or `pausing`, or
while it has a sandbox row that is neither paused nor destroyed and either
names a machine (`provider_ref` set) or was written less than the `waking`
deadline ago (its create may still be making one). So a `failed`,
`deleting`, `archiving` or `warm` thread whose machine still runs, is
still being destroyed, or could not be destroyed keeps its slot until the
machine is paused or gone; a destroy that never succeeds keeps it until
the sweep destroys the machine. Both caps count slots this one way. A
`failed` thread's kept paused machine holds no slot.

`waiting_for_slot_at` is set instead of entering `waking` when the thread
cannot have a machine yet. That is when the user holds
`max_active_threads` slots, when the whole service holds
`NANODE_MAX_SANDBOXES`, when the provider answered that it has no room, or
when a thread that has waited longer is ahead. A wake that makes a new
machine (from `cold`, or `failed` by way of `cold`) counts any machine the
thread still has besides it; a wake that reuses the thread's machine does
not count it twice. A re-drive (a lost daemon, a missed deadline) that
makes a new machine while the old one could not be destroyed keeps its one
slot: a known overshoot of one machine until the old one is gone. The
queue starts by itself: as soon as a slot frees, the first waiting thread
wakes, with no request from a client. The order is threads with an input
waiting first, then threads woken only to save their work
(`capsule_stale`); within each, the one that has waited longest. Under the
service-wide limit, another user's thread is only ahead if that user has
room for it, and the next thread started belongs to the waiting user who
holds the fewest slots, the order above breaking ties. Requests to start
the queue are coalesced: at most one runs and one waits per user, or one
for everyone under the service-wide limit.

When the provider has no room (`Capacity`), the thread waits with one
`notice` (`provider_busy`) per wait and is tried again after
`capacity_backoff` (15 seconds), doubling with each answer up to
`capacity_backoff_max` (5 minutes). The run of such answers is timed from
its first (`capacity_since`) and ends when the thread is next `active`;
other failed attempts in between neither end it nor count toward it. A
wake with a user's input waiting fails once the run has lasted
`capacity_wait` (one hour); the user's next message tries again, as for
any `failed` thread. A wake with no input waiting (one the reaper started,
such as a repair for `capsule_stale`) never fails this way. Nothing is
destroyed on `Capacity`: a thread that was being resumed goes back to
`warm` (or into `failed`) and keeps its paused machine. The `notice` says
whether the provider or the service's own limit made the thread wait.

A provider counts a paused machine against its limits (Daytona keeps a
stopped sandbox's disk), so while a thread waits on `Capacity` the user's
least recently used `warm` thread gives its machine up for it: it is
archived at once (`warm → archiving`, reason `make_room`), its capsule
verified and its machine destroyed as for an aged thread, and it ends
`cold` with the same reason. Only a thread whose saved work can be
verified (a capsule, not `capsule_stale`, not held for an incomplete one)
and that does not itself wait qualifies, and one at a time: none while
another of the user's threads is `archiving`. Another user's machine is
never taken. Whenever a thread gives its machines up for good (archived
or deleted), `capacity_retry_at` is cleared on every waiting thread, so
the queue tries the provider again at once.

### Rules

- **Every transition is a compare-and-swap** on `(id, state)`:
  `UPDATE threads SET state = $new, state_since = now(), state_deadline = … WHERE id = $id AND state = $old`.
  Zero rows updated means someone else moved the thread; the caller re-reads
  and decides again. No in-memory state is trusted across an `await`.
- **The cap is enforced under a per-user lock.** Every move into `waking`
  first takes a transaction-scoped advisory lock on the user, counts the
  slots the user holds (Thread lifecycle), and either moves the thread or
  sets `waiting_for_slot_at`. Simultaneous wakes cannot exceed the cap.
  A change of the user's settings takes the same lock, so once a lowered
  `max_active_threads` is answered, no thread starts above it.
  When `NANODE_MAX_SANDBOXES` is set, a second lock, one for the whole
  service, is taken after the user's and the same count is made across all
  users. Slots are counted nowhere else. A `failed` thread's kept paused
  machine holds no slot; resuming it takes one. Every step that gives a
  slot back (a pause, a move out of `waking`, `active` or `pausing`, and a
  destroy of a machine whose thread is in none of them, the sweep's
  included) starts the queue afterwards.
- **Sandbox rows are written before the provider is called.** Creating a
  sandbox bumps `threads.generation`, writes a `sandboxes` row with that
  generation and `key` `nanode-{thread_id}-{generation}`, and only then
  calls `create`, whose idempotency on the key lets a retry find the machine
  it made before. A re-drive destroys every earlier generation's sandbox
  before it creates a new one. Destroying a destroyed sandbox succeeds.
- **Transitional states have a deadline.** `waking` (default 10 minutes),
  `pausing` (10 minutes) and `archiving` (30 minutes) set `state_deadline`.
  The reaper re-drives any thread past its deadline, so a control plane that
  died mid-transition leaves nothing stuck.
- **Waking prefers the cheapest path and falls back.** From `warm`: `resume`
  the paused VM; on `NotFound`, or if the daemon does not reconnect in time,
  destroy the VM and restore from the capsule as if cold. A VM that was
  never paused (the provider cannot pause, so `pausing` went on to
  `archiving`, which closed the daemon first, and the capsule did not
  verify) is not resumed: its daemon reconnects by itself once the thread
  is `waking`. From `cold`:
  create a VM, `start_daemon`, and restore. When a thread with
  `capsule_stale` set has to be restored, the work since its last capsule
  is lost, and the control plane posts a `notice` (`restored_older_capsule`).
  A paused VM that holds the only copy of work is never destroyed because a
  resume failed. A VM **holds unsaved work** when `capsule_stale` is set or
  its latest capsule was found incomplete (`capsule_incomplete_n` equals
  `capsule_n`); every choice between keeping and destroying a VM after a
  failure uses this one test. When `resume` fails with anything but
  `NotFound` and the VM holds unsaved work, it is kept, the thread goes back to `warm` on
  the same generation, and the resume is tried again after one minute,
  doubling each time (`resume_retry_at`; nothing wakes it sooner). After
  the allowed attempts (three) the thread is `failed` with the VM kept, and
  a `notice` (`unavailable`) says so. A thread whose VM holds no unsaved
  work is restored from its capsule as above.
- **Pausing never waits on a failed capsule.** `pausing` asks the daemon for
  a capsule (`capsule.write`, reason `pause`, or `repair` when
  `capsule_stale` is set). If that fails or times out, the thread pauses
  anyway with `capsule_stale` set.
- **Archiving destroys nothing unverified.** `archiving` verifies the latest
  capsule's blobs (capsule.md, Verify before destroy) before it destroys the
  sandbox. When verification finds a blob missing or not matching its
  digest, the capsule service forgets the blob (and deletes an object that
  does not match), so the next `capsule.begin` asks for it again; the
  thread goes back to `warm` with `capsule_stale` set. A thread with
  `capsule_stale` set is not archived: the reaper wakes it (reason
  `capsule_stale`), and once it is `active` it starts pausing at once,
  which asks for a capsule with reason `repair`. The daemon never skips a
  `repair`, and a `skipped` answer never clears `capsule_stale`.
  Each failed attempt (a pause without a fresh capsule, or a capsule that
  did not verify) puts the next one off: by the user's `idle_to_warm_secs`
  after the first failure, doubling after each further one, up to 24 hours
  (`capsule_retry_at`), and never sooner than `warm_to_cold_secs` in `warm`.
  The first failure since the last committed capsule posts a `notice`
  (`capsule_failing`). The bound only delays: the machine is kept, and
  nothing is destroyed unverified.
  An incomplete capsule (capsule.md: an `omitted` entry with reason
  `not_captured`) never lets the machine be destroyed either: when every
  blob verifies but the capsule is incomplete, nothing is destroyed and the
  thread goes back to `warm`, but it is not marked stale and is not woken
  on a timer. The control plane posts one `notice` (`capsule_incomplete`,
  level `warning`, naming up to three of the paths) and records the
  capsule in `capsule_incomplete_n`; the thread is not archived again
  until a later capsule is committed (by a pause after the thread is used
  again), and that one is then verified as usual. Deleting the thread is
  not affected.
- **Entering `failed` destroys every sandbox the thread has.** Work since the
  last committed capsule is then lost. The exception is a paused VM kept
  because it holds unsaved work: after its resumes failed (above), after
  `Capacity` answers outlasted `capacity_wait` on a resume (Thread
  lifecycle), or when the reaper stopped a thread whose daemon left its
  inputs untaken (The reaper, step 3b). The generation is not bumped, the
  sweep leaves that VM alone, and the next wake of the `failed` thread
  resumes it.
- **No stranded messages.** After any move into `warm`, `cold` or `failed`,
  the writer checks again for pending inputs and, if there are any, wakes the
  thread (from `failed` by way of `cold`). The reaper's first step catches
  any it missed.
- **A message while pausing or archiving wins.** The thread goes back to
  `waking` once the in-flight step finishes; a paused VM is resumed, a
  destroyed one is restored. Neither state waits out its deadline on a
  failure: when the provider cannot pause the VM the thread goes back to
  `waking` on the running VM (and pauses once idle again), and when storage
  cannot be read to verify the capsule the thread goes back to `warm`,
  nothing destroyed, and is archived on a later try.
- **Activity resets the idle clock** (`last_used_at`): a user input, the
  end of a turn that served an input, terminal traffic, a live-view
  request, or a keepalive while the user drives the desktop. A turn in
  progress blocks pausing entirely; with no turn open, nothing the daemon
  reports keeps the thread awake. A daemon cannot hold
  its machine by itself: it may open a turn only for an input still owed
  one (daemon-protocol.md, Inputs and turns), and an input it never takes
  is given up on (The reaper, step 3b).
- **The user may pause a thread at once** (`POST …/pause`): an `active`
  thread that may pause at all (no turn open, nothing waiting, no restore
  pending) moves into `pausing` with reason `user_pause`, and the pause
  goes on as an idle one does, capsule first. An open turn is never
  interrupted for it: the client aborts the turn first.
- **The user may wake a thread without a message** (`POST …/wake`): a
  `warm` or `cold` thread moves into `waking` with reason `user_wake`; a
  `pausing` one does once its pause ends. No input is made. Nothing else a
  client does just by showing the machine wakes it: its terminal attaches
  with `no_wake` and its live view needs an `active` thread.
- **Daemon tokens are accepted only while** the thread is `waking`,
  `active` or `pausing` (daemon-protocol.md, Tokens). A revoked session
  token presented again bumps `generation` and re-drives the thread.

### Deleting

`DELETE /v1/threads/{id}` moves the thread to `deleting` from any state, and
every other writer's compare-and-swap then fails. The reaper drives it, in
order, each step idempotent:

1. Destroy every sandbox the thread has.
2. Delete its objects in storage: capsule blobs and manifests, artifacts.
3. Delete its rows: `events`, `client_messages`, `daemon_requests`,
   `sandboxes`, `capsules`, `capsule_blobs`, `artifacts`, `approvals`,
   `thread_watches`. Set `thread_id` to null on its `usage_ledger` rows,
   which are kept so that deleting a thread does not erase spend.
4. Delete the `threads` row, and send `thread.patch` with `deleted: true`.

### Deleting an account

`DELETE /v1/me`, in one transaction: inserts the user's row in
`account_deletions` (or, when a completed one is there, starts it again
by clearing `completed_at` and setting `requested_at`; an unfinished one
is left as it is); deletes their rows in `user_secrets`,
`model_accounts`, `chatgpt_sign_ins`, `chatgpt_hosts`,
`github_links`, `github_installations`, `github_installation_repos`,
`github_link_attempts`, `devices` and `live_activities`; and moves every thread of theirs
that is not `deleting` to `deleting`. Then it answers.

While a row without `completed_at` exists the control plane refuses the
user's other requests, closes their sockets, creates no thread for them,
starts no trigger for their threads, and gives their machines no secret
and no git credential. A token whose `iat` is not later than the row's
`completed_at` is refused in the same way for as long as the row exists.
What the control plane remembers of the user in memory (that their
settings row exists, their request limit, cached GitHub answers) is
forgotten at the first step and again at the last.

The tick drives the rest, each step idempotent and safe to run
concurrently:

1. Move every thread of the user that is not `deleting` to `deleting`
   (none should be left; this covers a writer that raced the request).
   Deleting, above, then does its work.
2. When the user has no thread left: delete every stored object under
   the user's prefixes (capsules and artifacts are stored under the
   user's id), then in one transaction delete their `user_settings` row,
   anything step 1 of the request would delete that has appeared since,
   and set `user_id` to null on their `usage_ledger` rows.
3. When the service holds the sign-in provider's admin key, delete the
   sign-in user through its admin API; a user who is already gone counts
   as done.
4. In one transaction, under the user's lock: delete once more every row
   the request's first step and step 2 delete (a write from another
   device can have raced them), and set `completed_at`. What the user
   wrote while the deletion ran does not outlive it, with one exception:
   a single write of a secret, a device or a setting that is in flight
   at that very instant is not ordered against this step and can
   survive. With the admin key it goes with the sign-in user; without
   it, it stays in the empty account.

The order matters. Secrets and the GitHub link go first, so that a
machine that will not be destroyed cannot keep them usable. The sign-in
user goes last: its deletion fires the trigger on `auth.users`, which
records an account deletion and moves the user's threads to `deleting`,
and by then the row is there and no thread is left, so it changes
nothing.

The tick does not wait for this work. It starts a pass for each account
in the background, one pass per user at a time in a process, so a slow
store or sign-in provider holds up neither the rest of the tick nor
another user's deletion. A pass that fails is tried again no sooner than
a minute later, then at doubling intervals up to an hour; nothing is
skipped, and a restart of the service starts from a minute again. A
pass asked for while one runs for the same user runs once more after
it, unless that one failed. An
account that is waiting for its next try does not count as work the
service must stay awake for. Deleting the objects ends a pass when a
page of the listing deleted nothing new (the next pass lists again), so
a store that keeps listing an object it will not delete cannot hold a
pass for ever.

### The reaper

The tick. An in-process timer runs it every `NANODE_TICK_INTERVAL_SECS`
(default 10) while the service is up. `POST /internal/cron/tick` runs it
too: Supabase Cron calls that every minute with the bearer
`CRON_SHARED_SECRET` (32 bytes or more) once the deployer has run
`scripts/install-cron.sh`, so that threads still move when the host has
put the service to sleep. No migration creates the jobs, because the
address and the secret differ per deployment; they are kept in Supabase
Vault. Without the secret the cron routes are refused. A cron route
starts the work and answers 202 at once with `{"started": true}`
(`false` when a sweep is already running in the process, which is not
started twice), so the work is not cut short when the caller hangs up. The tick is safe to run concurrently and does,
in order:

1. `warm`, `cold` and `failed` threads with pending inputs that are not
   already waiting for a slot: wake.
2. Open turns past `max_turn_secs`, or with nothing from the daemon for 15
   minutes (`last_daemon_output_at`): send `abort` (or keep it in
   `pending_abort`). A turn still open 60 seconds after such an abort: treat
   the daemon as lost (daemon-protocol.md, Turn limits).
3. `active` threads whose daemon has not been seen for 120 seconds
   (`sandboxes.last_seen_at`, no socket connected): declare the daemon lost.
   3b. `active` threads whose connected daemon has left an input untaken
   for `unanswered_input_limit` (10 minutes: no turn serving an input is
   open, an input waits above `delivered_input_seq`, and the idle clock has
   not moved). The inputs it owes a turn get an outcome (`input.cancelled`,
   reason `no_events`, written by the control plane), the mark passes them,
   a turn open that serves no input is closed, a `notice` (`unavailable`)
   says so, and the daemon is sent an `abort`. The thread then pauses as
   usual (a capsule asked for first) and moves to `failed`: its paused
   machine is kept when it holds unsaved work, and destroyed otherwise. The
   user's next message starts it again.
4. `active` threads idle past the user's `idle_to_warm_secs` with no open
   turn, and `active` threads woken for `capsule_stale`: start pausing. An
   input appended to a thread clears its mark of being woken for
   `capsule_stale`, so it then pauses only once idle. Under
   `NANODE_MAX_SANDBOXES`, while another user waits for a slot they have
   room for, a user holding more than their share (the limit divided by the
   users holding or waiting for a slot, at least 1) has threads idle for
   `fair_share_grace` (60 seconds), with no open turn and nothing waiting,
   paused now: the longest idle first, only as many as they hold above
   their share. An open turn is never interrupted for this.
5. `warm` threads older than `warm_to_cold_secs`: start archiving, or wake
   them if `capsule_stale` is set and `capsule_retry_at` has passed. A
   thread whose latest capsule was found incomplete is left alone, and so
   is one waiting for a slot.
6. Transitional threads past `state_deadline`: re-drive.
7. `deleting` threads: carry the deletion on.
8. Threads waiting for a slot: start those that may start now, in the
   order given under "Thread lifecycle". This catches any start that was
   missed when a slot freed.
9. Accounts in `account_deletions`: carry the deletion on (Deleting an
   account).

Steps 2, 3 and 3b count silence and absence from no earlier than the start
of the control-plane process, so that after a restart every daemon has the full
interval to reconnect and no turn is aborted for the outage.

The sweep. The service's own timer runs it shortly after start and then
hourly; `POST /internal/cron/sweep`, hourly from the same Cron and with
the same secret, runs it too. One sweep runs at a time in a process; a
second asked for meanwhile is not started. It does:

- List the provider's machines carrying Nanode's label. Skip any younger
  than the `waking` deadline, which may be a create still in flight.
  Destroy the rest that Postgres does not know, believes destroyed, or holds
  for an older generation, and every running machine whose thread should
  have none (`cold`, `failed`, `deleting`, or gone), except the paused
  machine a `failed` thread keeps at its generation (Rules).
- Delete capsule blobs unreferenced for 24 hours, under the thread's
  advisory lock.
- Delete the objects in `capsule_orphans`: copies of manifests no longer
  retained, or stored for a thread being deleted, whose first delete
  failed. A commit notes each such key before it deletes the object, and
  forgets it once the delete succeeds.
- Delete the bytes of stored artifacts past `expires_at` and set
  `bytes_deleted_at`; the row stays, so the event that names it still
  names something. Delete pending artifacts begun more than an hour ago,
  with their objects. Count again the stored bytes of each thread noted
  in `storage_recounts`, except one being deleted. Delete
  `daemon_requests` rows older than 24 hours.
- When it destroyed a machine or cleared a row, start the queue: each may
  have held a slot.

## Usage

Three meters write to `usage_ledger`, and each write also bumps the totals on
`threads` in the same transaction.

| Meter | Written when | Quantity |
|---|---|---|
| `model` | The proxy finishes a model call | input, output, cache read and cache write tokens; cost from the price table in configuration; `turn_id` from the forwarder's `x-nanode-turn` header |
| `sandbox` | A sandbox leaves a billed state, and every few minutes while it runs | seconds in each state, with the provider's per-state, per-resource rates for its size |
| `storage` | A capsule or artifact is committed or deleted | bytes now stored for the thread |

A `model` row holds the provider's own counts when the call ran to its
final usage. A streamed call cut short before it (the client went, or the
provider stalled past the idle timeout) closes the provider's connection
and is charged an estimate, marked `estimated` on the row: output tokens
are the larger of what the provider had reported and one per 3 bytes of
content seen (text, thinking and tool input), at most the request's
`max_tokens`; input tokens are the provider's from `message_start`, or one
per 3 bytes of the request body if none came. A stream the provider ended
with an `error` event is charged what it reported, not estimated. A
non-streamed call whose client goes is read to its end, for the provider's
usage, before its row is written. The provider's request id is kept in the
row's `meta`, so an estimate can be checked against the provider's bill.

A thread has at most `model_calls_per_thread` (4) model calls in flight,
counted from the moment the proxy accepts the call until its row is
written. One more is refused at once with 429, code `rate_limited`,
`retry-after: 1` and error type `api_error`, which the harness retries.

A `sandbox` row covers a span of whole seconds and is dated (`ts`) by the
span's start. A span is cut where a calendar month (UTC) begins, so each
row lies in one month. Spans end at the database's clock, never the
control plane's.

A turn's `usage` (events.md) is the sum of the `model` rows with its
`turn_id`, taken after the control plane has waited up to 5 seconds for the
thread's model calls still in flight.

Budgets are checked in the model proxy before each call: the thread's total
against `thread_budget_usd_micros` and the user's month against
`monthly_budget_usd_micros`, where 0 means no budget. Over budget, the proxy
answers 402 with code `budget_exceeded`, the turn fails with that code, and
the thread posts a `notice` (`budget_exceeded`).

The check reads what the ledger holds when the call starts, so calls
racing at the edge of a budget may all go through: spend can end past the
budget by at most the cost of the calls in flight, which the cap above
bounds. A thread posts the notice once per budget period: once per thread
budget amount, and once per month and monthly amount, each remembered on
its own (`threads.budget_notice` and `threads.budget_notice_month`), so
moving between the two posts nothing new. A call refused for a budget
whose notice is already posted writes nothing and takes no lock.
