-- The capsule that verification found incomplete (a `not_captured` entry
-- in its manifest). While it is still the thread's latest capsule, the
-- thread is not archived again (data-model.md, Archiving destroys nothing
-- unverified); a later capsule ends that.

alter table public.threads
  add column capsule_incomplete_n bigint;
