# 0009 Lifecycle engine

Date: 2026-12-03. Status: provisional (the plan's default, made concrete).

Thread lifecycle is a state column changed only by compare-and-swap
updates, with a deadline on every transitional state. A reaper endpoint
re-drives anything past its deadline, so a crash mid-transition repairs
itself on the next tick. Each step is idempotent.

The reaper is called by Supabase Cron every minute, which works even when
the control plane has been put to sleep by its host, and by an in-process
timer while the service is up.

No workflow engine. Revisit only if threads get stuck in practice.
