-- Phase 4 queue (data-model.md, Thread lifecycle): a thread the provider
-- had no machine for waits for a slot again and is retried with backoff.
--
-- capacity_failures counts the `Capacity` answers since the thread was last
-- `active`; at the allowed wake attempts the thread is `failed`.
-- capacity_retry_at is when it may next be started. busy_noticed is set once
-- the thread has posted `provider_busy` for its current wait, so the notice
-- is posted once per wait. All three are cleared when the thread is next
-- `active`, `failed` or `deleting`.

alter table public.threads
  add column capacity_failures integer not null default 0,
  add column capacity_retry_at timestamptz,
  add column busy_noticed boolean not null default false;

-- The queue, oldest first: what the gate and the promotion read.
create index threads_waiting on public.threads (waiting_for_slot_at, id)
  where waiting_for_slot_at is not null;
