-- A thread whose capsule keeps failing is woken for it less and less often
-- (data-model.md, Archiving destroys nothing unverified).
--
-- capsule_failures counts the capsule attempts that failed since the last
-- committed capsule; capsule_retry_at is when a stale `warm` thread may be
-- woken to try again. Both are cleared by the next committed capsule.

alter table public.threads
  add column capsule_failures integer not null default 0,
  add column capsule_retry_at timestamptz;
