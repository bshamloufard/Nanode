# Spec: the Daytona adapter and the fake Daytona

Phase 0. One implementer. Read `docs/contracts/sandbox-provider.md` (all of
it, above all "Daytona v0"), `docs/research/daytona.md` and
`docs/research/daytona-fake-surface.md` first, and check anything you rely
on against Daytona's current v0 OpenAPI documents (linked from the research
file); they are newer than any memory of them. The trait and its types are
already in `crates/nanode-sandbox/src/types.rs`; do not change them without
saying so.

No Daytona key exists yet. Everything here is proved against the fake only,
and the tests and your report must say so.

## What

1. **The adapter** (`crates/nanode-sandbox/src/daytona.rs`, more files under
   `src/daytona/` if you like), `provider = "daytona"`. `reqwest` with
   rustls, no vendor SDK. It implements `SandboxProvider` exactly as the
   contract's Daytona tables say (operations, state mapping, error mapping),
   and `ProviderCheckHooks` (`timers_off` reads the three intervals back;
   `force_stop` is `POST /sandbox/{id}/stop` and a poll until `stopped`).
   - Configuration is a struct with a `from_env()` beside it:
     `DAYTONA_API_URL` (default `https://app.daytona.io/api`),
     `DAYTONA_API_KEY`, `DAYTONA_ORGANIZATION_ID` (optional header),
     `DAYTONA_TARGET` (optional region), a map from (`image`, `size`) to a
     snapshot name (`DAYTONA_SNAPSHOTS`, JSON), the agent user's name, the
     daemon path (default the contract's), per-call deadlines, the poll
     interval, and the pricing and pool numbers that fill `Capabilities`
     (defaults from the research file; tier 1 pool). A public
     `nanode_sandbox::daytona::from_env()` returns something that is both
     a provider and its hooks.
   - A startup check (`verify()`), called by the control plane and the
     provider check, confirms each configured snapshot exists, is active or
     can be activated, and is of class `linux-vm`; it refuses otherwise.
   - No hidden state: everything comes from `SandboxRef`, labels, or
     Daytona. Every call has a deadline. Polling uses the configured
     interval with jitter and honours 409 and `Retry-After`. The API key is
     never logged; request and response bodies are never logged at info.
   - `exec` shell-quotes argv into the toolbox's `command` string. Write
     the quoting yourself with tests (spaces, quotes, `$`, newlines, empty
     argument); a mistake here is a command injection.
   - `start_daemon` must be safe to repeat: if the `nanode` session already
     runs a live daemon, it writes the boot file and starts nothing.
   - The boot file is written with mode 0600 and owned by the agent user;
     say in your report how (the toolbox upload's permissions, or an `exec`
     of `install`), and what you could not confirm without a real account.
2. **The fake** (`crates/nanode-fakes`, module `daytona`): an axum server on
   port 0 that implements the surface in `daytona-fake-surface.md`, with
   Daytona's own shapes, status codes and error bodies, and that **really
   runs things**, so the provider check means something against it:
   - A sandbox is a directory and a process group on this machine.
     Absolute paths the adapter uses (`/run/nanode/…`, the daemon path) are
     mapped under the sandbox's directory; the daemon path is mapped to a
     real `nanoded` binary given in the fake's configuration, and
     `NANODE_HOME` is set under the sandbox's directory for what it starts.
   - Toolbox `process/execute` and session `exec` run the command through
     `sh -c` in the sandbox's directory and process group, with the timeout
     honoured. `runAsync` leaves the process running and reports it.
   - `pause` sends `SIGSTOP` to the group and walks `started → pausing →
     paused`; `start` from `paused` sends `SIGCONT`; `stop` kills the group
     and keeps the directory; `start` from `stopped` leaves it with no
     processes (so the adapter must start the daemon again); `delete`
     removes both. Transitional states last a configurable short time so
     the adapter's polling is exercised, and a lifecycle call during one
     answers 409.
   - Container-class snapshots answer 422 to pause. The toolbox does not
     answer while a sandbox is paused. Names are unique (409 on a
     duplicate create). Timers are stored and read back. Signed preview
     URLs are served by the fake itself as a reverse proxy to the
     sandbox's local port, expire, and can be revoked.
   - Fault knobs the tests need: fail the next N calls with a given status;
     lose a sandbox (404 from then on); quota exhausted; an inactive
     snapshot; `Retry-After` on 429.
   - A wrong or missing key is 401. The fake's key is generated at run
     time or passed in by the test; no key literal in the repository
     except `nanode-dummy-…` names.
   - `nanode-fakes` will also hold fakes of other vendors in phase 1; keep
     the crate laid out for that (one module per vendor, a small shared
     helper for "serve this router on port 0 and give me the URL").
   - For tests the fake needs a daemon to run. `nanoded` is being written
     by another implementer now. Until the orchestrator joins the work,
     use a tiny stand-in script in your tests (a shell script that sleeps),
     and make the daemon path a configuration value.

## How we will know it works

- Adapter tests against the fake (all named or documented as fake-only):
  create is idempotent under two concurrent calls with one key; create
  sends the three timer values and they read back off; the state and error
  tables, row by row; pause and resume report `Memory` and a process
  survives; stop then resume reports `Restarted` and runs `start_daemon`
  again; `exec` never resumes and fails on a paused machine; `exec` as the
  agent user; `list` pages; `expose_port` reaches a server in the sandbox
  and `revoke_port` stops it; destroy is idempotent; `NotFound` after loss;
  `Capacity` on quota; an inactive snapshot is activated once; a
  container-class snapshot is refused by `verify()`; 429 with `Retry-After`
  becomes `Transient` with that delay; a deadline is honoured when the fake
  hangs.
- The shell-quoting tests.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace` pass.

## Must not

- Touch `crates/nanode-sandbox/src/local.rs`, `crates/nanode-daemon`,
  `crates/nanode-provider-check` or `crates/nanode-proto`: other
  implementers are in them now.
- Call the real Daytona API.

## In your report

Besides the usual: every place where the fake encodes a guess about
Daytona's behaviour that only a real account can confirm. That list goes to
the owner with the request for a key.
