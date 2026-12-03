-- Phase 5: artifacts whose bytes are in Nanode's storage (data-model.md,
-- artifacts; daemon-protocol.md, artifact.begin and artifact.commit).
--
-- `artifact.begin` writes a row with `stored` and `pending` set;
-- `artifact.commit` clears `pending` and sets `seq` and `expires_at`, and
-- from then on the bytes count toward the thread's stored bytes. A pending
-- row never committed is deleted by the sweep, with its object. The sweep
-- deletes the bytes of a stored artifact
-- past `expires_at` and sets `bytes_deleted_at`; the row stays, so the
-- event that names it still names something.
--
-- The object's key is derived from the row (`artifacts/{user_id}/
-- {thread_id}/{id}`) and never stored: the owner can read these rows.
--
-- Rows written before this are linked artifacts (pull requests, links):
-- neither pending nor stored.
alter table public.artifacts
  add column pending boolean not null default false,
  add column stored boolean not null default false,
  add column duration_ms bigint,
  add column bytes_deleted_at timestamptz;

-- The sweep's two scans.
create index artifacts_expiring on public.artifacts (expires_at)
  where stored and bytes_deleted_at is null and expires_at is not null;
create index artifacts_pending on public.artifacts (created_at)
  where pending;
