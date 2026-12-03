-- The blob sweep looks for blobs no retained manifest has referred to for a
-- day. Most rows are referenced (null), so a partial index stays small.
create index capsule_blobs_unreferenced_since_idx
  on public.capsule_blobs (unreferenced_since)
  where unreferenced_since is not null;
