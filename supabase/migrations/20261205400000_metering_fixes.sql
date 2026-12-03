-- Phase 4 metering fixes (data-model.md, Usage).
--
-- A model call cut short before the provider's final usage is charged an
-- estimate of its output; its row says so, for the usage view and a later
-- reconciliation against the provider's own figures. Rows written before
-- this were never estimated.
alter table public.usage_ledger
  add column estimated boolean not null default false;

-- A sandbox row is dated by the start of its span, so the piece of a span
-- that a month's start cuts off counts in the month it was in. Rows written
-- before this were dated by the end of their span; date them the same way.
-- Their amounts and totals do not change.
update public.usage_ledger
  set ts = span_from
  where kind = 'sandbox' and span_from is not null and ts <> span_from;

-- The budget notices are remembered apart: `budget_notice` holds the thread
-- budget's (`thread:<limit>`), `budget_notice_month` the monthly budget's
-- (`month:<yyyy-mm>:<limit>`), so posting one never forgets the other.
alter table public.threads add column budget_notice_month text;
update public.threads
  set budget_notice_month = budget_notice, budget_notice = null
  where budget_notice like 'month:%';
