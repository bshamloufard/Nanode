# 0009 Lifecycle engine

Date: 2026-12-03. Status: provisional (the plan's default, made concrete).

Thread lifecycle is a state column changed only by compare-and-swap
updates, with a deadline on every transitional state. A reaper endpoint
re-drives anything past its deadline, so a crash mid-transition repairs
itself on the next tick. Each step is idempotent.

The reaper is called by an in-process timer while the service is up
(the tick every `NANODE_TICK_INTERVAL_SECS`, 10 seconds by default; the
sweep hourly), and by Supabase Cron (the tick every minute, the sweep
hourly), which works even when the control plane has been put to sleep by
its host. The Cron jobs are made by `scripts/install-cron.sh`, not by a
migration, because the address and the secret differ per deployment.
(Corrected in phase 7: until then nothing created the jobs and nothing
but the Cron route ran the sweep.)

No workflow engine. Revisit only if threads get stuck in practice.
