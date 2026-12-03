# Spec: meters, budgets and the usage endpoints

Phase 4. One implementer. In `crates/nanode-control`: `metering.rs`,
`store/usage.rs`, `store/sandboxes.rs`, `backend.rs` (budgets), the one
marked seat in `store/capsules.rs`, new migrations (`20261205000000_…` to
`20261205090000_…`), and `tests/metering.rs`. Read `p4-overview.md` first,
then `data-model.md` ("Usage"), `client-protocol.md` (the `Usage` object,
the two usage endpoints, Codes), `events.md` (`turn.completed`, `notice`),
and `docs/research/daytona.md` (prices).

## Seams already written

- `metering.rs`: `routes()` (merged into the API router; holds today's
  `GET /v1/threads/{id}/usage` handler, moved from `api.rs`, and the seat
  for `GET /v1/usage`), and `tick(core, &due)`, which the reaper's tick
  calls right after its first query. Both are yours to fill in.
- `Config::rates_path` (`NANODE_RATES_FILE`): an optional JSON file that
  overrides the built-in rate table, in the manner of
  `pricing::PriceTable::load`.

Phase 1 wrote the `model` meter and the budget check in the proxy's
backend. This spec finishes the other two meters and what budgets do to a
thread.

## What

1. **Sandbox meter.** A `sandbox` ledger row whenever a sandbox leaves a
   billed state (running, paused) and, while one runs, every five minutes:
   seconds in the state since the last row, the size, and the cost from a
   rate table in configuration (per provider, per size, per state:
   per-second micro-dollar rates worked out from vCPU, memory and disk
   prices; Daytona's list prices are the default, the local provider is
   free). Rows are written from the `sandboxes` row's own timestamps, so a
   restart of the control plane neither loses nor double-counts time:
   repeating a write for the same span changes nothing. The row for a
   state change is written in the same transaction as the change
   (`store/sandboxes.rs`: paused, resumed, destroyed). The periodic write
   is `metering::tick` and does nothing when no sandbox is running.
2. **Storage meter.** A `storage` row when a capsule is committed and when
   blobs or a thread's objects are deleted: bytes now stored for the
   thread. Monthly storage cost is worked out when read, from byte-hours
   between rows and a configured price per GiB-month.
3. **Totals.** Each ledger write bumps the thread's totals in the same
   transaction, and the `Usage` on a thread carries `sandbox_secs` and
   `stored_bytes` as client-protocol.md defines them.
4. **`GET /v1/usage`** (`from?`, `to?`) and **`GET /v1/threads/{id}/usage`**
   as the contract defines them, from the ledger, including threads
   deleted since (their rows have no thread; they are summed into the
   total and listed once as the contract says, or reported if it does not
   say).
5. **Budgets.** Over budget the proxy already answers 402 and the harness
   fails the turn with `budget_exceeded` (harness-pi.md). Now also: a
   `notice` (`budget_exceeded`) is posted once per thread per budget
   period (the seat in `backend.rs`), saying which budget is spent. The
   thread budget counts the thread's model and sandbox cost; the monthly
   budget counts model, sandbox and storage cost of the calendar month in
   UTC. A budget of 0 means none. Raising a budget takes effect at the
   next model call. A new message to a thread over budget still wakes it;
   its turn fails at the first model call. (Refusing to wake at all would
   save that short wake; it is not in the contract and is left out.)
6. **A model call in flight when the budget is crossed** finishes and is
   charged; the next is refused. Two calls racing at the edge may both go
   through: say so in data-model.md ("Usage") if it does not already.

## How we will know it works

Against real Postgres, with time supplied by the test where it matters:

- sandbox rows for a thread that runs, pauses, resumes and is destroyed
  add up to the wall time in each state to the second; a restart in the
  middle (drop the service, build it again) loses and repeats nothing; two
  ticks at once write one row;
- the periodic write makes no query when nothing runs (count them);
- storage rows after two capsules and a delete give the right bytes;
- the usage endpoints: sums equal the ledger, `from`/`to` bounds are
  half-open and tested at the boundary, another user's threads never
  appear, a deleted thread's spend is still in the total;
- budgets: thread budget and monthly budget each stop a thread at the
  first call past the limit, post one notice per period, and let it run
  again when raised; a budget of 0 means none; month rollover resets the
  monthly count and allows a new notice;
- money is exact: property test that summing ledger rows in any order
  equals the totals columns.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test -p nanode-control` pass.

## Must not

- Touch `lifecycle.rs`, `store/lifecycle.rs`, `core.rs`, `config.rs`,
  `app.rs`, `api.rs`, `hub.rs`, `client_ws.rs`, `push.rs`, the proxies'
  request handling, `crates/nanode-daemon`, `crates/nanode-fakes`,
  `crates/nanode-proto`. If you need a change in one of them, make the
  smallest one and say so in your report.
- Store or compute money in floating point.
- Make the periodic write cost a query when nothing runs: `tick` is given
  the reaper's `DueThreads`; use its `busy` count and an in-memory clock.
