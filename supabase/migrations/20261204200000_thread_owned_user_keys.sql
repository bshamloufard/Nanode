-- Rows that belong to a thread (events, client_messages, artifacts,
-- approvals) are removed with it, and a thread is removed with its user, so
-- they need no foreign key of their own to auth.users. Having one made every
-- event append deadlock-prone against a user's deletion: the append locks
-- the thread row and then needs the user row for the key check, while the
-- deletion holds the user row and then needs the thread row.

alter table public.events drop constraint events_user_id_fkey;
alter table public.client_messages drop constraint client_messages_user_id_fkey;
alter table public.artifacts drop constraint artifacts_user_id_fkey;
alter table public.approvals drop constraint approvals_user_id_fkey;
