-- Phase 5: threads whose stored bytes must be counted again (data-model.md,
-- the sweep).
--
-- The sweep marks expired artifacts' bytes deleted and, in the same
-- transaction, notes their threads here. Each thread's recount then writes
-- the storage meter's row and removes the note in one transaction, so a
-- recount that fails, or never runs because the process stopped, is done
-- by a later sweep.
create table public.storage_recounts (
  thread_id uuid primary key references public.threads (id) on delete cascade,
  since timestamptz not null default now()
);

alter table public.storage_recounts enable row level security;
revoke all on table public.storage_recounts from anon, authenticated;
