# Spec: the command-line client, the end-to-end harness and the exit test

Phase 1, second wave: starts when the control plane, the proxies, the
daemon and the fakes have been joined on the phase branch. One implementer.
Read `p1-overview.md` first, then `docs/contracts/client-protocol.md` and
`docs/contracts/events.md` in full.

## What

1. **`nanode`** (`crates/nanode-cli`), the stand-in for the phone. It uses
   only the client protocol, with `nanode-proto` types, and it is the
   reference client the iOS app will be compared against, so its handling
   of the protocol is exact: the `seq` rules of events.md guarantee 7, the
   delta rules of guarantee 10, `rev` on `thread.patch`, reconnect with
   backoff and resubscribe from the last applied `seq`, `auth` on token
   refresh, close codes.
   - Configuration: `NANODE_URL`, `SUPABASE_URL`, `SUPABASE_PUBLISHABLE_KEY`,
     and a state directory (`NANODE_CONFIG_DIR`, default the platform's
     configuration directory) holding the session (mode 0600) and the
     `device_id`.
   - Commands: `login --email --password` (password from a flag, an
     environment variable or a prompt; Supabase password grant; refreshes
     the session when it is near expiry), `logout`, `whoami`,
     `threads [--all]`, `new [--repo owner/name] [--base branch] [--model m]
     [--title t] [message]`, `send <thread> <text> [--steer]`,
     `watch <thread> [--from-start|--after n]`, `run …` (`new` with a
     message, then `watch` until the turn that message started completes;
     exit status 0 for `completed`, 2 for `failed`, 3 for `aborted`;
     2 also when the thread fails after the message, before that turn
     ends),
     `abort <thread>`, `approve <thread> <approval> [--deny]`,
     `events <thread> [--after n] [--before n] [--limit n]`,
     `usage [<thread>]`, `settings [get|set key value]`.
   - Output: for people by default (one line per event, streamed text
     printed as it arrives, tool calls with their output indented); with
     `--json`, one JSON object per line: every server message as received
     (`event`, `delta`, `thread.patch`, …) plus the client's own
     `{"client": "gap" | "resubscribed" | "reconnected", …}` records, so a
     test can assert on exactly what a client saw.
   - A library half (`nanode_cli::client`) with the connection and the
     state machine, so tests drive it in-process.
2. **`nanode-e2e`** (`crates/nanode-e2e`): a library that starts a whole
   system inside a test and hands back a handle: a fresh database, the
   three fakes, the control plane on port 0 with the local provider (real
   `nanoded`, real Pi from `harness/node_modules`, the extension from
   `extensions/nanode`), a seeded repository, a signed-in user, and helpers
   to run the `nanode` binary and parse its `--json` output, to wait for an
   event, and to tear everything down (processes, directories, database)
   even when the test fails. Later phases' exit tests are written on it;
   make it pleasant.
3. **The exit test** `walking_skeleton`, as the overview's "The exit test"
   lists, plus:
   - `steer_and_queue`: a second message while the first turn runs is
     consumed into it; a third after it ends starts a new turn;
   - `abort_stops_turn`: abort during a slow scripted answer ends the turn
     `aborted` with `aborted_by: user`;
   - `reconnect_misses_nothing`: the client's socket is cut mid-turn (the
     harness gives a way to do that) and the client ends with a complete,
     gap-free log;
   - `two_clients_see_the_same`: two devices of one user watch one thread
     and end with identical logs; a second user gets 404 for it.

## How we will know it works

The tests above pass three times in a row on a loaded machine
(`cargo test -p nanode-e2e -- --test-threads=1`, then with the default
thread count). They are fake-only and say so in their output. Unit tests
for the client's state machine cover: an event out of order, a duplicate, a
gap, a delta before `item.started`, a delta with a gap, a snapshot with
`text_offset`, a stale `thread.patch`.

`cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
and `cargo test --workspace` pass.

## Must not

- Reach into the control plane's database or internals from the client.
  The e2e harness may read the database and the fakes' records to assert.
- Fix a failing end-to-end test by loosening it or by adding a sleep. A
  failure is either a bug in a component (report it with the evidence; fix
  it if it is small and obviously right, in its own commit, and say so) or
  a wrong contract (report it).
