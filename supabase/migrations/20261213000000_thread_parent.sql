-- Background sessions (decision 0026): a thread another thread's agent
-- started (`thread.start`, daemon-protocol.md) names that thread, is
-- marked as started by an agent for good, and a thread counts the threads
-- it started since its user's last message.

alter table public.threads
  add column parent_thread_id uuid,
  add column spawned boolean not null default false,
  add column spawn_count integer not null default 0 check (spawn_count >= 0);

-- "The threads of this parent", for deleting a thread.
create index threads_parent_thread_id on public.threads (parent_thread_id)
  where parent_thread_id is not null;

-- `spawned` is set when `thread.start` makes the thread and never cleared:
-- it, not the link, keeps a started thread from starting others, since the
-- link goes when the parent is deleted.

-- The link is kept by triggers, not by a foreign key, for the reason
-- 20261204320000_thread_user_trigger.sql gives for `user_id`: Postgres
-- re-checks a foreign key on an UPDATE that leaves the key alone when the
-- row's current version was written by the same transaction, so every
-- transaction that updates a spawned thread twice (a state move, then an
-- event append) would take a key-share lock on its parent's row, and
-- deleting the parent while that runs would deadlock with it.

-- A new thread (or a changed parent) must name a thread of the same user
-- that exists. The key-share lock makes a concurrent deletion of the
-- parent wait for this transaction, after which the deletion clears the
-- link; a parent already gone, or another user's, leaves the new thread
-- with none (the control plane checks for that and refuses).
create function public.thread_parent_exists() returns trigger
language plpgsql
set search_path = ''
as $$
begin
  if new.parent_thread_id is not null then
    perform 1 from public.threads
      where id = new.parent_thread_id and user_id = new.user_id
      for key share;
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

-- A deleted thread's children stay, with no parent. The control plane
-- clears the links itself before it deletes a thread, so it can tell the
-- children's clients; this catches any other deletion. `rev` moves: the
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

-- Clearing a link changes nothing else: the write that orphans a thread
-- does not apply a model change waiting for it to be idle (the next write
-- that finds it idle does, and says so).
create or replace function public.thread_apply_next_model() returns trigger
language plpgsql
set search_path = ''
as $$
begin
  if new.next_model is not null
     and new.parent_thread_id is not distinct from old.parent_thread_id
     and (new.state in ('warm', 'archiving', 'cold', 'failed')
          or (new.open_turn_id is null and new.last_input_seq <= new.delivered_input_seq)) then
    new.model := new.next_model;
    new.effort := new.next_effort;
    new.next_model := null;
    new.next_effort := null;
  end if;
  return new;
end
$$;
