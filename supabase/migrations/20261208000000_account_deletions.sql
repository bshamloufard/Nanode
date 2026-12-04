-- Phase 7: deleting an account (data-model.md, "Deleting an account";
-- client-protocol.md, "Deleting the account").
--
-- A row is present from DELETE /v1/me; completed_at is set when the last
-- step is done, and the sweep deletes the row 24 hours later. It has no
-- foreign key to auth.users: it must outlive the user's other rows, and
-- the sign-in user is deleted before it is completed.

create table public.account_deletions (
  user_id uuid primary key,
  requested_at timestamptz not null default now(),
  completed_at timestamptz
);

alter table public.account_deletions enable row level security;
revoke all on table public.account_deletions from anon, authenticated;
