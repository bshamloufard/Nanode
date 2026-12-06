-- An idle thread's machine pauses after five minutes by default, not ten:
-- a machine left running costs, and a paused one resumes in seconds with
-- nothing lost.
alter table public.user_settings alter column idle_to_warm_secs set default 300;

-- Every user has a settings row, made with the default on first sight, so
-- the old default is stored as 600 in every row nobody changed. Those move
-- to the new one. A user who chose ten minutes on purpose cannot be told
-- apart from them (600 was the only default there has been); they can set
-- it back in their settings.
update public.user_settings set idle_to_warm_secs = 300 where idle_to_warm_secs = 600;

-- A user's two sleep intervals, with the defaults for a user with no
-- settings row: the one place the control plane's queries read them from,
-- for the reaper's rules and for the times a client is shown
-- (`pauses_at`, `shuts_down_at`).
create function public.user_idle_to_warm_secs(uid uuid) returns integer
language sql
stable
set search_path = ''
as $$
  select coalesce((select idle_to_warm_secs from public.user_settings where user_id = uid), 300)
$$;

create function public.user_warm_to_cold_secs(uid uuid) returns integer
language sql
stable
set search_path = ''
as $$
  select coalesce((select warm_to_cold_secs from public.user_settings where user_id = uid), 259200)
$$;

revoke all on function public.user_idle_to_warm_secs(uuid) from public, anon, authenticated;
revoke all on function public.user_warm_to_cold_secs(uuid) from public, anon, authenticated;
