-- The capsule service makes no storage call inside a transaction. The
-- sweep marks the blobs it is about to delete (`deleting_since`) under the
-- thread's capsule lock, deletes them outside it, then removes their rows.
-- Each of its two steps bumps `threads.capsule_sweeps`, so a commit that
-- read storage before a sweep step can tell, under the lock, that it must
-- read again.
alter table public.capsule_blobs add column deleting_since timestamptz;
alter table public.threads add column capsule_sweeps bigint not null default 0;
