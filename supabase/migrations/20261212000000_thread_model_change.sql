-- A thread's model and effort can change after it is created, from its
-- next turn (client-protocol.md, Changing the model; decision 0025). The
-- change waits here until the thread is idle. `model` and `effort` stay
-- what the thread runs on now: the model proxy allows only `model`.
alter table public.threads
  add column next_model text,
  add column next_effort text,
  add constraint threads_next_effort_with_model check (next_model is not null or next_effort is null);

-- The one place a waiting change takes effect: any write of the row that
-- finds the thread idle moves it into `model` and `effort`. Idle is no turn
-- open and no input owed one, or no machine running at all; then no model
-- call can be under way, so the proxy never sees a turn change model part
-- way. Every write that ends a turn or settles an input writes the row.
create function public.thread_apply_next_model() returns trigger
language plpgsql
set search_path = ''
as $$
begin
  if new.next_model is not null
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

revoke all on function public.thread_apply_next_model() from public, anon, authenticated;

create trigger thread_apply_next_model
  before update on public.threads
  for each row execute function public.thread_apply_next_model();
