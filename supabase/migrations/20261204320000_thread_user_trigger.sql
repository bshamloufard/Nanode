-- A thread goes with its user, but through a trigger, not a foreign key.
--
-- With the foreign key, deleting a user could deadlock with any transaction
-- that updates a thread row twice (a state move, then an event append).
-- Postgres re-checks a foreign key on an UPDATE that leaves the key alone
-- when the row's current version was written by the same transaction, so
-- the second update took a key-share lock on the auth.users row while
-- holding the thread row. The deletion holds the auth.users row and then,
-- in its cascade, waits for the thread row: a cycle. Without the foreign
-- key, an update of a thread never touches auth.users.

alter table public.threads drop constraint threads_user_id_fkey;

-- A new thread (or a changed owner) must name a user. The key-share lock
-- makes a concurrent deletion of that user wait for this transaction, after
-- which the deletion's trigger below removes the thread.
create function public.thread_user_exists() returns trigger
language plpgsql
set search_path = ''
as $$
begin
  perform 1 from auth.users where id = new.user_id for key share;
  if not found then
    raise foreign_key_violation using message = 'threads.user_id names no user';
  end if;
  return new;
end
$$;

create trigger thread_user_exists
  before insert or update of user_id on public.threads
  for each row execute function public.thread_user_exists();

-- A deleted user's threads go with them, and their rows with the threads.
create function public.delete_user_threads() returns trigger
language plpgsql
security definer
set search_path = ''
as $$
begin
  delete from public.threads where user_id = old.id;
  return old;
end
$$;

revoke all on function public.thread_user_exists() from public, anon, authenticated;
revoke all on function public.delete_user_threads() from public, anon, authenticated;

create trigger delete_user_threads
  after delete on auth.users
  for each row execute function public.delete_user_threads();
