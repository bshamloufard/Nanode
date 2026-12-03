-- A paused machine that holds work no capsule has is never destroyed
-- because resuming it failed (data-model.md, Rules). The thread goes back
-- to `warm` and the resume is tried again later.
--
-- resume_failures counts the failed resumes since the thread was last
-- `active`; resume_retry_at is when the next may start.

alter table public.threads
  add column resume_failures integer not null default 0,
  add column resume_retry_at timestamptz;
