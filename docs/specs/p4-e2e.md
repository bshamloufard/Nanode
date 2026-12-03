# Spec: the ten-thread test and the usage test

Phase 4, second wave: starts when the meters, the queue and push have been
joined. One implementer. `crates/nanode-e2e`, `crates/nanode-cli`. Read
`p4-overview.md` ("The exit tests").

## What

1. The harness starts the fake APNs and can register a device; it can read
   the local provider's record of how many sandboxes were alive over time
   (add a high-water mark to the local provider if it has none).
2. `ten_threads_in_parallel` and `usage_shows_per_thread` as the overview
   defines them.
3. `a_push_for_each_reason`: a turn ending, an approval request and a pull
   request each reach the registered device once, and none arrives while
   the device is in the foreground on that thread.
4. `nanode usage [--thread <id>] [--from] [--to]` prints the usage
   endpoints; `nanode threads` shows a waiting thread as waiting.

## How we will know it works

Each test passes three times in a row with `--test-threads=1` and with the
default thread count, leaves no process and no temporary directory, and
says `fake-only` in its output. Every earlier end-to-end test still
passes.

## Must not

- Loosen a test, add a sleep, or raise a timeout to get a pass.
