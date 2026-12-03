# 0002 Durable events plus ephemeral deltas

Date: 2026-12-03. Status: provisional.

The plan says every event has a sequence number, the app resumes from the
last one it applied, and streamed text is batched about every 50 ms.

Storing every text fragment as a numbered row would write about twenty rows
a second per streaming thread and fill the log with fragments nobody reads
again. So there are two kinds of thing on the wire:

- **Durable events**, numbered per thread, stored in Postgres, replayed on
  reconnect.
- **Deltas**, which carry streamed text, are not stored and have no number.
  Each carries the character offset it starts at.

The no-gaps, no-duplicates promise is kept by three rules: a client appends
a delta only when its offset matches what the client holds; the baseline
sent on subscribe carries the text of every unfinished item; and
`item.completed` carries the whole item and replaces whatever was
accumulated.

Rejected: Supabase Realtime (bills per recipient message, replays 25);
numbering deltas (cost, and no reader benefits).
