-- Phase 3 lifecycle (data-model.md, Thread lifecycle): what the control
-- plane needs to resume, restore and re-drive a thread after a restart.

alter table public.threads
  -- The reason of the last move into waking. A thread woken for
  -- capsule_stale starts pausing as soon as it is active.
  add column woken_for text,
  -- The capsule the current generation's machine is to restore; null when
  -- no restore is pending (a fresh machine, a resumed one, or a restore
  -- that has reported restore.done).
  add column restore_n bigint,
  -- The older capsule to try if restore_n fails to restore, as the restore
  -- plan named it; null when there is none.
  add column restore_fallback_n bigint;

-- The reaper's sweep looks for sandbox rows that were never confirmed by
-- the provider, and every live row of a thread.
create index sandboxes_live on public.sandboxes (thread_id) where destroyed_at is null;
