-- Phase 4 meters (data-model.md, Usage).
--
-- A `sandbox` row covers the span [span_from, ts) of one machine in one
-- state; (sandbox_id, span_from) is unique, so writing the same span again
-- changes nothing. sandbox_id is not a foreign key: the sandbox row goes
-- with its thread, the ledger row stays.
--
-- A `storage` row says how many bytes the thread holds from `ts` on
-- (`bytes`), and closes the span before it: span_bytes were held over
-- [span_from, ts). Storage cost is worked out from these spans when read.
alter table public.usage_ledger
  add column sandbox_id uuid,
  add column span_from timestamptz,
  add column span_bytes bigint;

create unique index usage_ledger_sandbox_span
  on public.usage_ledger (sandbox_id, span_from)
  where sandbox_id is not null;

-- The latest storage row of a thread.
create index usage_ledger_thread_storage
  on public.usage_ledger (thread_id, ts)
  where kind = 'storage';

-- The time up to which the machine's billed time is in the ledger; null
-- while it is not billed (its create has not returned). Machines already
-- running are billed from now on.
alter table public.sandboxes add column metered_at timestamptz;
update public.sandboxes set metered_at = now()
  where destroyed_at is null and provider_ref <> '';

-- The periodic write looks for running machines.
create index sandboxes_metered
  on public.sandboxes (metered_at)
  where destroyed_at is null and paused_at is null and metered_at is not null;

-- The budget whose notice the thread last posted, so each budget period
-- posts one (`thread:<limit>` or `month:<yyyy-mm>:<limit>`).
alter table public.threads add column budget_notice text;
