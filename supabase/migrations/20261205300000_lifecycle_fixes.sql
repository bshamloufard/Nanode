-- Phase 4 lifecycle fixes (data-model.md, Thread lifecycle and Rules).
--
-- capacity_since: when the current run of `Capacity` answers began. A wake
-- with a user's input waiting fails once it has lasted `capacity_wait`;
-- cleared when the thread is next `active`, `failed` or `deleting`.
--
-- open_turn_for_input: the open turn named an input still owed a turn, or
-- took one in (`input.consumed`). Only such a turn moves the idle clock
-- when it ends, and only such a turn keeps the reaper from giving up on
-- inputs the daemon has not taken.

alter table public.threads
  add column capacity_since timestamptz,
  add column open_turn_for_input boolean not null default false;

-- Turns open now were opened under the old rule: treat them as serving
-- inputs.
update public.threads set open_turn_for_input = true where open_turn_id is not null;
