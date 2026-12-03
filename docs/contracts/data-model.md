# Data model and lifecycle

Postgres is the only durable state the control plane has. Object storage
holds capsule and artifact bytes; Postgres holds the pointers to them.

The schema lives in `supabase/migrations/` and is applied by the control
plane's migrator and by the Supabase CLI alike. This document is the intent;
the migrations are the fact.

## Tables

Every table has `user_id` and row-level security that lets a signed-in user
**read** only their own rows. The control plane connects with a role that
bypasses row-level security and is the only writer, with one exception:
`user_settings` rows may be updated by their owner.

| Table | One row per | Key columns |
|---|---|---|
| `user_settings` | user | `idle_to_warm_secs` (600), `warm_to_cold_secs` (259200), `max_active_threads` (5), `thread_budget_usd_micros`, `monthly_budget_usd_micros`, `default_model`, `notify` |
| `threads` | thread | `id`, `user_id`, `title`, `repo` (json), `model`, `state`, `state_since`, `state_deadline`, `queued_at`, `last_seq`, `delivered_input_seq`, `last_activity_at`, `sandbox_id`, `capsule_n`, `archived_at`, usage totals |
| `events` | durable event | `(thread_id, seq)` primary key, `ts`, `type`, `turn_id`, `data` (json), `boot_id`, `boot_n`; unique `(thread_id, boot_id, boot_n)` when `boot_id` is set |
| `client_messages` | accepted client message | `(user_id, client_msg_id)` primary key, `thread_id`, `seq`. Makes resends idempotent. |
| `sandboxes` | sandbox ever created | `id`, `thread_id`, `provider`, `provider_ref`, `generation`, `state`, `size`, `created_at`, `paused_at`, `destroyed_at`, `last_seen_at`, `boot_jti`, `boot_used_at` |
| `capsules` | committed capsule | `(thread_id, n)` primary key, `manifest` (json), `at_seq`, `bytes`, `created_at` |
| `artifacts` | artifact | `id`, `thread_id`, `kind`, `title`, `mime`, `bytes`, `storage_key`, `url`, `seq`, `expires_at` |
| `approvals` | approval request | `id`, `thread_id`, `kind`, `summary`, `details`, `status`, `requested_seq`, `resolved_at` |
| `usage_ledger` | metered amount | `id`, `thread_id`, `kind` (`model`, `sandbox`, `storage`), `quantity` fields, `cost_usd_micros`, `ts`, `meta` |
| `devices` | push device | `(user_id, apns_token)`, `environment`, `bundle_id`, `updated_at`, `disabled_at` |
| `user_secrets` | user secret | `(user_id, name)`, `ciphertext`, `nonce`, `key_version` |
| `github_installations` | GitHub App installation | `installation_id`, `user_id`, `account_login` |
| `thread_watches` | branch a thread cares about | `thread_id`, `repo_full_name`, `branch`, `pr_number`, `head_sha` |
| `webhook_deliveries` | webhook received | `(source, delivery_id)` primary key, `received_at`. Makes webhooks idempotent. |

### Appending an event

One transaction:

1. `UPDATE threads SET last_seq = last_seq + 1, last_activity_at = now() WHERE id = $1 RETURNING last_seq`.
   The row lock is what makes `seq` gapless and ordered.
2. `INSERT INTO events (thread_id, seq, …)`. For a daemon event the unique
   key `(thread_id, boot_id, boot_n)` rejects a resend; the transaction then
   rolls back and the earlier `seq` is returned.

Fan-out to sockets happens after commit, in `seq` order, from a per-thread
queue in the control plane.

### Inputs

Inputs are not a table. An input is a `message.user` or `trigger.received`
event; `threads.delivered_input_seq` is the highest input the daemon has
acknowledged. Pending inputs are the input events above that mark, and they
are what "queued while a thread wakes" means.

## Thread lifecycle

```
            message, trigger, terminal             daemon connected, restore done
   cold ───────────────────────────────▶ waking ───────────────────────────────▶ active
     ▲                                     ▲                                        │
     │ capsule confirmed,                  │ message, trigger, terminal            │ idle for idle_to_warm_secs,
     │ sandbox destroyed                   │                                        │ no turn open
     │                                     │                                        ▼
 archiving ◀──────────────────────────── warm ◀──────────────────────────────── pausing
              warm for warm_to_cold_secs          capsule written, sandbox paused
```

| State | Sandbox | Meaning |
|---|---|---|
| `cold` | none | Only the capsule exists. A new thread starts here with no capsule. |
| `waking` | being created or resumed | Inputs queue. |
| `active` | running, daemon connected | Compute is being paid for. |
| `pausing` | running | Final capsule is being written, then the provider pauses the VM. |
| `warm` | paused | Disk only. |
| `archiving` | paused, being destroyed | The latest capsule is verified, then the VM is destroyed. |
| `failed` | none or unknown | A transition failed more times than allowed. A new message retries from `cold`. |

`queued_at` is set instead of entering `waking` when the user is at
`max_active_threads` (counting `waking`, `active` and `pausing`). When a slot
frees, the oldest queued thread wakes.

### Rules

- **Every transition is a compare-and-swap** on `(id, state)`:
  `UPDATE threads SET state = $new, state_since = now(), state_deadline = … WHERE id = $id AND state = $old`.
  Zero rows updated means someone else moved the thread; the caller re-reads
  and decides again. No in-memory state is trusted across an `await`.
- **Every step is idempotent.** Creating a sandbox uses the thread id and
  `generation` as an idempotency label, so a retry finds the sandbox it made
  before. Destroying a destroyed sandbox succeeds.
- **Transitional states have a deadline.** `waking`, `pausing` and
  `archiving` set `state_deadline`. The reaper re-drives any thread past its
  deadline, so a control plane that died mid-transition leaves nothing stuck.
- **Waking prefers the cheapest path and falls back.** From `warm`: resume
  the paused VM; if the daemon does not reconnect in time, destroy the VM and
  restore from the capsule as if cold. From `cold`: create a VM and restore.
- **Nothing is destroyed before its capsule is confirmed.** `archiving`
  checks that the latest capsule's objects exist in storage with the
  recorded sizes before it destroys the sandbox.
- **A message while pausing or archiving wins.** The thread goes back to
  `waking` once the in-flight step finishes; a paused VM is resumed, a
  destroyed one is restored.
- **Activity resets the idle clock.** A user input, a daemon event, open
  terminal traffic, or a live-view session counts. A turn in progress blocks
  pausing entirely.

### The reaper

`POST /internal/cron/tick`, called every minute by Supabase Cron with a
shared secret, and by an in-process timer while the service is up. It is
safe to run concurrently and does, in order:

1. `active` threads idle past the user's `idle_to_warm_secs` and with no
   open turn: start pausing.
2. `warm` threads older than `warm_to_cold_secs`: start archiving.
3. Transitional threads past `state_deadline`: re-drive.
4. Queued threads with a free slot: wake.

`POST /internal/cron/sweep`, nightly: list the provider's sandboxes carrying
Nanode's label, compare with `sandboxes`, and destroy any that Postgres does
not know or believes destroyed. It also deletes capsule blobs no retained
manifest refers to and artifacts past `expires_at`.

## Usage

Three meters write to `usage_ledger`, and each write also bumps the totals on
`threads` in the same transaction.

| Meter | Written when | Quantity |
|---|---|---|
| `model` | The proxy finishes a model call | input, output, cache read and cache write tokens; cost from the price table in configuration |
| `sandbox` | A sandbox leaves the running state, and every few minutes while it runs | seconds, with the provider's per-second rate for its size |
| `storage` | A capsule or artifact is committed or deleted | bytes now stored for the thread |

Budgets are checked in the model proxy before each call: the thread's total
against `thread_budget_usd_micros` and the user's month against
`monthly_budget_usd_micros`. Over budget, the proxy answers 402 with code
`budget_exceeded`, the turn fails with that code, and the thread posts a
`notice`.
