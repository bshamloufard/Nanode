-- Background sessions (decision 0026): a thread another thread's agent
-- started (`thread.start`, daemon-protocol.md) names that thread, and a
-- thread counts the threads it started since its user's last message.

alter table public.threads
  add column parent_thread_id uuid,
  add column spawn_count integer not null default 0 check (spawn_count >= 0);

-- "The threads of this parent", for the delete trigger below.
create index threads_parent_thread_id on public.threads (parent_thread_id)
  where parent_thread_id is not null;

-- The link is kept by triggers, not by a foreign key, for the reason
-- 20261204320000_thread_user_trigger.sql gives for `user_id`: Postgres
-- re-checks a foreign key on an UPDATE that leaves the key alone when the
-- row's current version was written by the same transaction, so every
-- transaction that updates a spawned thread twice (a state move, then an
-- event append) would take a key-share lock on its parent's row, and
-- deleting the parent while that runs would deadlock with it.

-- A new thread (or a changed parent) must name a thread that exists. The
-- key-share lock makes a concurrent deletion of the parent wait for this
-- transaction, after which the deletion's trigger below clears the link;
-- a parent already gone leaves the new thread with none.
create function public.thread_parent_exists() returns trigger
language plpgsql
set search_path = ''
as $$
begin
  if new.parent_thread_id is not null then
    perform 1 from public.threads where id = new.parent_thread_id for key share;
    if not found then
      new.parent_thread_id := null;
    end if;
  end if;
  return new;
end
$$;

create trigger thread_parent_exists
  before insert or update of parent_thread_id on public.threads
  for each row execute function public.thread_parent_exists();

-- A deleted thread's children stay, with no parent. `rev` moves: the
-- client's `Thread` lost its `parent_thread_id`.
create function public.orphan_thread_children() returns trigger
language plpgsql
set search_path = ''
as $$
begin
  update public.threads set parent_thread_id = null, rev = rev + 1
   where parent_thread_id = old.id;
  return old;
end
$$;

revoke all on function public.thread_parent_exists() from public, anon, authenticated;
revoke all on function public.orphan_thread_children() from public, anon, authenticated;

create trigger orphan_thread_children
  after delete on public.threads
  for each row execute function public.orphan_thread_children();
