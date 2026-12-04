-- Phase 7 (M4): a user deleted in auth.users by anything other than the
-- last step of Deleting an account (an operator in the sign-in provider's
-- dashboard, say) is deleted as an account (data-model.md, "Deleting an
-- account"; decision 0020, rule 7).
--
-- The trigger on auth.users used to delete the user's threads, and their
-- rows with them, so the control plane never destroyed their machines or
-- the objects stored for them. Now it records the account deletion (a row
-- in account_deletions, as DELETE /v1/me writes it) and moves each of the
-- user's threads to `deleting`, as a state move does: a new generation, so
-- no daemon token of the old one is accepted, and a `thread.state` event.
-- The reaper then deletes the threads (machines, then objects, then rows)
-- and carries the account's deletion on to the end.
--
-- When the deletion is the control plane's own last step, its row is there
-- and not completed, and the user has no thread left: nothing changes.
--
-- Lock order (data-model.md): the deletion holds the user's row, then
-- takes the threads' rows, as before. No transaction that holds a thread's
-- row then needs its user's row.
--
-- The thread's deadline is already passed, so the reaper's next tick
-- takes the deletion up (no task here starts it).

create or replace function public.delete_user_threads() returns trigger
language plpgsql
security definer
set search_path = ''
as $$
begin
  insert into public.account_deletions (user_id) values (old.id)
    on conflict (user_id) do update set requested_at = now(), completed_at = null
    where public.account_deletions.completed_at is not null;

  with moved as (
    update public.threads set
      state = 'deleting',
      state_since = now(),
      state_deadline = now(),
      generation = generation + 1,
      wake_attempts = 0,
      resume_failures = 0,
      resume_retry_at = null,
      restore_n = null,
      restore_fallback_n = null,
      waiting_for_slot_at = null,
      capacity_failures = 0,
      capacity_retry_at = null,
      capacity_since = null,
      busy_noticed = false,
      last_seq = last_seq + 1,
      rev = rev + 2
    where user_id = old.id and state <> 'deleting'
    returning id, last_seq, user_id
  )
  insert into public.events (thread_id, seq, user_id, ts, type, data)
    select id, last_seq, user_id, now(), 'thread.state',
           jsonb_build_object('state', 'deleting', 'reason', 'deleted')
    from moved;

  return old;
end
$$;

revoke all on function public.delete_user_threads() from public, anon, authenticated;
