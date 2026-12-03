-- The size `capsule.begin` was told for a blob no commit has recorded yet.
-- The claims not yet committed count against the per-capsule cap, so a
-- daemon cannot collect upload URLs for more than one capsule's worth.
alter table public.capsule_blobs add column claimed_bytes bigint;
