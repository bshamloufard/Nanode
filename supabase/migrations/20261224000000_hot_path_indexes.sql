-- Every durable event updates its thread's row. While an index holds a
-- column that the update moves (`last_activity_at`), Postgres writes a new
-- entry into every index of the table each time. Without one, and with room
-- left on the page, the update touches no index (a heap-only tuple) and the
-- old version is reclaimed without a vacuum.
--
-- Safe on a live database: nothing is rewritten and no row is lost, and the
-- old service runs on either set of indexes. It is one transaction, which
-- holds until it commits:
-- - on client_messages, SHARE: messages wait while its index is built, and
--   for the rest (0.9 s for 520,000 rows on a busy laptop);
-- - on threads, SHARE while its index is built (0.5 s for 52,000 rows
--   there), which holds back every append, then ACCESS EXCLUSIVE for the
--   drop, which also holds back reads, for some milliseconds.
-- It first waits for transactions that are writing to these tables, and
-- later ones wait behind it.

-- The foreign key to threads: deleting a thread read the whole table.
create index client_messages_thread on public.client_messages (thread_id);

-- A user's threads. The lists by last activity sort the user's own, which
-- they read whole anyway.
create index threads_user on public.threads (user_id);
-- For pages filled from now on.
alter table public.threads set (fillfactor = 70);
drop index public.threads_user_activity;
