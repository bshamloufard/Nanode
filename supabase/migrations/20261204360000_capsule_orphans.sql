-- Storage objects that no row names any more and whose delete has not
-- succeeded yet: the copy of a manifest no longer retained, or one a commit
-- stored while its thread was being deleted. The sweep deletes them. No
-- foreign key: the thread may be gone.

create table public.capsule_orphans (
  key text primary key,
  since timestamptz not null default now()
);

alter table public.capsule_orphans enable row level security;
revoke all on table public.capsule_orphans from anon, authenticated;
