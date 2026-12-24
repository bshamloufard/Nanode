# Spec: the CI test, the terminal test and the secrets test

Phase 6, second wave: starts when the four pieces have been joined. One
implementer. `crates/nanode-e2e`, `crates/nanode-cli`, `scripts/dev-up.sh`.
Read `p6-overview.md` ("The exit tests") and the four specs' reports the
orchestrator gives you.

## What

1. `nanode term <thread> [--terminal <id>]`: an interactive terminal in
   the caller's own terminal (raw mode, resize forwarded, a documented
   escape to leave), and `--exec '<line>'` for scripts and tests: send a
   line, print output until it is quiet for a moment, exit.
2. `nanode secrets [list | set <NAME> | delete <NAME>]` (`set` reads the
   value from standard input, never from the command line),
   `nanode github [link | repos | unlink]` (`link` prints the two URLs),
   `nanode files <thread> [path]`, `nanode diff <thread>`.
3. The three exit tests as the overview defines them. The harness links
   GitHub through the real flow against the fake instead of seeding the
   tables, and every earlier end-to-end test does the same. The scripted
   agent's reaction to the CI trigger is driven by the fake model's
   script; the fake CI's log may carry it (the fake model reads its
   script from the prompt), which is also a fair picture of why a real
   log is quoted as data.
4. `scripts/dev-up.sh` starts everything this phase adds (the webhook
   secret and the secrets key are made at run time, never written in the
   repository) and its help says how to try a terminal, a secret and a
   CI failure by hand.

## How we will know it works

Each new test passes three times in a row with `--test-threads=1` and
with the default thread count, leaves no process, no temporary directory
and no shared memory, and says `fake-only` in its output. Every earlier
end-to-end test still passes.

## Must not

- Loosen a test, add a sleep, or raise a timeout to get a pass.
- Change code outside your paths: report what is wrong instead.
