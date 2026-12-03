-- Nanode's schema (docs/contracts/data-model.md). Every table of the data
-- model, including those later phases fill, so the schema stays stable.
--
-- Row-level security is on for every table. A signed-in user may read their
-- own rows of threads, events, artifacts, approvals, usage_ledger,
-- user_settings and devices. Every other table has no policy and no grant
-- to anon or authenticated. Clients write nothing directly: the control
-- plane connects with a role that bypasses row-level security and is the
-- only writer. Grants are revoked explicitly because Supabase grants
-- everything on new tables in `public` to anon and authenticated by default.

-- One row per user: settings, created on first sight of the user.
create table public.user_settings (
  user_id uuid primary key references auth.users (id) on delete cascade,
  idle_to_warm_secs integer not null default 600,
  warm_to_cold_secs integer not null default 259200,
  max_active_threads integer not null default 5,
  max_turn_secs integer not null default 7200,
  thread_budget_usd_micros bigint not null default 0,
  monthly_budget_usd_micros bigint not null default 0,
  -- Null means the server's default model.
  default_model text,
  notify jsonb not null default '{"turn_done": true, "needs_input": true, "artifact": true}',
  created_at timestamptz not null default now(),
  updated_at timestamptz not null default now()
);

create table public.threads (
  id uuid primary key,
  user_id uuid not null references auth.users (id) on delete cascade,
  title text not null,
  repo jsonb,
  model text not null,
  state text not null default 'cold'
    check (state in ('cold', 'waking', 'active', 'pausing', 'warm', 'archiving', 'failed', 'deleting')),
  state_since timestamptz not null default now(),
  state_deadline timestamptz,
  -- Bumped by every update that changes a field of the client's Thread.
  rev bigint not null default 1,
  -- The current sandbox generation; tokens of any other are refused.
  generation bigint not null default 0,
  waiting_for_slot_at timestamptz,
  capsule_stale boolean not null default false,
  last_seq bigint not null default 0,
  last_read_seq bigint not null default 0,
  -- The seq of the newest input (message.user or trigger.received).
  last_input_seq bigint not null default 0,
  -- The daemon's input mark. Pending inputs: last_input_seq > delivered_input_seq.
  delivered_input_seq bigint not null default 0,
  last_activity_at timestamptz not null default now(),
  last_used_at timestamptz not null default now(),
  open_turn_id uuid,
  turn_started_at timestamptz,
  last_daemon_output_at timestamptz,
  -- {reason, through_input_seq} of an abort the daemon has not confirmed.
  pending_abort jsonb,
  -- When the open turn was last asked to abort; drives the 60-second rule.
  abort_requested_at timestamptz,
  -- A turn the control plane closed itself, owed a recovery trigger once a
  -- daemon is connected again.
  recovery_turn_id uuid,
  daemon_boot_id uuid,
  acked_event_n bigint not null default 0,
  sandbox_id uuid,
  capsule_n bigint,
  -- Wake attempts since the thread last became active.
  wake_attempts integer not null default 0,
  archived_at timestamptz,
  created_at timestamptz not null default now(),
  -- Usage totals (the Usage object of the client protocol).
  input_tokens bigint not null default 0,
  output_tokens bigint not null default 0,
  cache_read_tokens bigint not null default 0,
  cache_write_tokens bigint not null default 0,
  model_calls bigint not null default 0,
  model_cost_usd_micros bigint not null default 0,
  sandbox_secs bigint not null default 0,
  sandbox_cost_usd_micros bigint not null default 0,
  stored_bytes bigint not null default 0
);

create index threads_user_activity on public.threads (user_id, last_activity_at desc);
create index threads_state on public.threads (state);

create table public.events (
  thread_id uuid not null references public.threads (id) on delete cascade,
  seq bigint not null,
  user_id uuid not null,
  ts timestamptz not null,
  type text not null,
  turn_id uuid,
  data jsonb not null default '{}',
  -- The daemon boot and counter an event came from; null for the control
  -- plane's own events.
  boot_id uuid,
  boot_n bigint,
  primary key (thread_id, seq),
  unique (thread_id, boot_id, boot_n)
);

create index events_turn on public.events (thread_id, turn_id) where turn_id is not null;

create table public.client_messages (
  user_id uuid not null,
  client_msg_id text not null,
  thread_id uuid not null references public.threads (id) on delete cascade,
  seq bigint not null,
  created_at timestamptz not null default now(),
  primary key (user_id, client_msg_id)
);

create table public.daemon_requests (
  thread_id uuid not null references public.threads (id) on delete cascade,
  key text not null,
  method text not null,
  -- {"ok": true, "result": …} or {"ok": false, "error": {code, message}}.
  result jsonb not null,
  created_at timestamptz not null default now(),
  primary key (thread_id, key)
);

create table public.sandboxes (
  id uuid primary key,
  thread_id uuid not null references public.threads (id) on delete cascade,
  generation bigint not null,
  key text not null unique,
  provider text not null,
  -- Empty until the provider's create returns.
  provider_ref text not null default '',
  state text not null,
  size text not null,
  created_at timestamptz not null default now(),
  paused_at timestamptz,
  destroyed_at timestamptz,
  last_seen_at timestamptz,
  boot_jti uuid,
  boot_used_at timestamptz,
  -- The confirmed session token.
  session_jti uuid,
  -- The session token issued in the last welcome, not yet confirmed by a status.
  pending_session_jti uuid,
  unique (thread_id, generation)
);

create table public.capsules (
  thread_id uuid not null references public.threads (id) on delete cascade,
  n bigint not null,
  manifest jsonb not null,
  at_seq bigint not null,
  bytes bigint not null,
  created_at timestamptz not null default now(),
  primary key (thread_id, n)
);

create table public.capsule_blobs (
  thread_id uuid not null references public.threads (id) on delete cascade,
  sha256 text not null,
  bytes bigint,
  created_at timestamptz not null default now(),
  verified_at timestamptz,
  unreferenced_since timestamptz,
  primary key (thread_id, sha256)
);

create table public.artifacts (
  id uuid primary key,
  thread_id uuid not null references public.threads (id) on delete cascade,
  user_id uuid not null,
  kind text not null,
  title text not null,
  mime text,
  bytes bigint,
  storage_key text,
  url text,
  seq bigint,
  expires_at timestamptz,
  created_at timestamptz not null default now()
);

create index artifacts_thread on public.artifacts (thread_id);

create table public.approvals (
  id uuid primary key,
  thread_id uuid not null references public.threads (id) on delete cascade,
  user_id uuid not null,
  turn_id uuid,
  item_id text,
  kind text not null,
  summary text not null,
  details jsonb not null default '{}',
  -- Null while pending.
  decision text check (decision in ('approved', 'denied', 'cancelled')),
  resolved_by text,
  requested_seq bigint,
  expires_at timestamptz,
  resolved_at timestamptz,
  created_at timestamptz not null default now()
);

create index approvals_thread on public.approvals (thread_id);

create table public.usage_ledger (
  id uuid primary key default gen_random_uuid(),
  user_id uuid not null,
  -- Cleared when the thread is deleted, so spend is kept.
  thread_id uuid references public.threads (id) on delete set null,
  turn_id uuid,
  kind text not null check (kind in ('model', 'sandbox', 'storage')),
  input_tokens bigint not null default 0,
  output_tokens bigint not null default 0,
  cache_read_tokens bigint not null default 0,
  cache_write_tokens bigint not null default 0,
  seconds bigint not null default 0,
  bytes bigint not null default 0,
  cost_usd_micros bigint not null default 0,
  ts timestamptz not null default now(),
  meta jsonb not null default '{}'
);

create index usage_ledger_turn on public.usage_ledger (thread_id, turn_id);
create index usage_ledger_user_ts on public.usage_ledger (user_id, ts);

create table public.devices (
  user_id uuid not null,
  device_id uuid not null,
  -- Null when the device has no token. A token belongs to one device.
  apns_token text unique,
  environment text,
  bundle_id text,
  updated_at timestamptz not null default now(),
  disabled_at timestamptz,
  primary key (user_id, device_id)
);

create table public.user_secrets (
  user_id uuid not null,
  name text not null,
  ciphertext bytea not null,
  nonce bytea not null,
  key_version integer not null,
  updated_at timestamptz not null default now(),
  primary key (user_id, name)
);

create table public.github_installations (
  installation_id bigint primary key,
  user_id uuid not null,
  account_login text not null,
  created_at timestamptz not null default now()
);

create table public.thread_watches (
  thread_id uuid not null references public.threads (id) on delete cascade,
  repo_full_name text not null,
  branch text not null,
  pr_number bigint,
  head_sha text,
  primary key (thread_id, repo_full_name, branch)
);

create table public.webhook_deliveries (
  source text not null,
  delivery_id text not null,
  received_at timestamptz not null default now(),
  primary key (source, delivery_id)
);

-- Row-level security: on everywhere; reads of one's own rows where the data
-- model allows them; no grants anywhere else.

alter table public.user_settings enable row level security;
alter table public.threads enable row level security;
alter table public.events enable row level security;
alter table public.client_messages enable row level security;
alter table public.daemon_requests enable row level security;
alter table public.sandboxes enable row level security;
alter table public.capsules enable row level security;
alter table public.capsule_blobs enable row level security;
alter table public.artifacts enable row level security;
alter table public.approvals enable row level security;
alter table public.usage_ledger enable row level security;
alter table public.devices enable row level security;
alter table public.user_secrets enable row level security;
alter table public.github_installations enable row level security;
alter table public.thread_watches enable row level security;
alter table public.webhook_deliveries enable row level security;

revoke all on table
  public.user_settings, public.threads, public.events, public.client_messages,
  public.daemon_requests, public.sandboxes, public.capsules, public.capsule_blobs,
  public.artifacts, public.approvals, public.usage_ledger, public.devices,
  public.user_secrets, public.github_installations, public.thread_watches,
  public.webhook_deliveries
from anon, authenticated;

grant select on table
  public.user_settings, public.threads, public.events, public.artifacts,
  public.approvals, public.usage_ledger, public.devices
to authenticated;

create policy "own rows" on public.user_settings
  for select to authenticated using (user_id = (select auth.uid()));
create policy "own rows" on public.threads
  for select to authenticated using (user_id = (select auth.uid()));
create policy "own rows" on public.events
  for select to authenticated using (user_id = (select auth.uid()));
create policy "own rows" on public.artifacts
  for select to authenticated using (user_id = (select auth.uid()));
create policy "own rows" on public.approvals
  for select to authenticated using (user_id = (select auth.uid()));
create policy "own rows" on public.usage_ledger
  for select to authenticated using (user_id = (select auth.uid()));
create policy "own rows" on public.devices
  for select to authenticated using (user_id = (select auth.uid()));
