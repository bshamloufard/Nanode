# Spec: the local provider, the first daemon, and the provider check

Phase 0. One implementer. Read `docs/contracts/sandbox-provider.md` and
`docs/contracts/daemon-protocol.md` (Connections, Boot file, WebSocket
framing, Handshake) first. The trait and its types are already in
`crates/nanode-sandbox/src/types.rs`; do not change them without saying so.

## What

1. **`nanoded`, first cut** (`crates/nanode-daemon`, binary `nanoded`). Only
   the connection half of the daemon; phase 1 builds the rest on it.
   - `nanoded --boot-file <path>`: reads the file, deletes it, removes every
     `NANODE_*` variable from its own environment (read what it needs first).
     `NANODE_HOME` (default `/var/lib/nanode`) is where it keeps
     `run/session_token` (mode 0600).
   - Dials `{control_url}/v1/daemon/ws` (http→ws, https→wss) with
     `Authorization: Bearer <token>`: the session token when it has one,
     else the boot token. Sends `hello` (a new `boot_id` per process;
     `start` is `fresh` on a first connect without a session-token file,
     `restarted` on a first connect with one, `resumed` on a reconnect by
     the same process). On `welcome` saves the session token to its file
     before anything else, then sends a `status`.
   - Pings every 15 seconds, treats two missed pongs as dead, reconnects
     forever with jittered backoff from 0.25 s to 10 s. On close 4401 reads
     the boot-file path again and uses a boot token found there. On 4410
     exits. On 4409 stops using that connection.
   - `SIGTERM` exits cleanly. A second `nanoded` started with the same
     `NANODE_HOME` while one is running exits at once with status 0 and
     leaves the first alone (a lock file), after handing it nothing: the
     adapter has already written the boot file where the running daemon
     will look.
   - Message types: `crates/nanode-proto` is being written in parallel and
     is not there yet. Define the few messages you need (`hello`, `welcome`,
     `status`) in one small private module with a comment saying phase 1
     replaces it with `nanode-proto`.
2. **The local provider** (`crates/nanode-sandbox/src/local.rs`),
   `provider = "local"`, isolation `Process`, pause `Memory`. A machine is a
   directory under a configured root, holding `meta.json` (key, labels,
   state, created_at, process group id) so the provider keeps no state in
   memory and a new provider value over the same root sees the same
   machines. Inside the machine directory, the contract's absolute paths
   are mapped under it: the boot file at `<dir>/run/nanode/boot.json`,
   `NANODE_HOME` at `<dir>/var/lib/nanode`, the workspace at
   `<dir>/workspace`.
   - `create`: idempotent on the key (two concurrent calls make one
     directory; use an exclusive create). `start_daemon`: writes the boot
     file (0600), starts the configured daemon binary in its own process
     group with a scrubbed environment (`PATH`, `HOME`, `NANODE_HOME`, plus
     variables the configuration says to pass), stdout and stderr to
     `<dir>/daemon.log`. `pause`: `SIGSTOP` to the process group; `resume`:
     `SIGCONT` and a fresh boot file, `Memory`; if the group is gone
     (machine was "stopped"), start the daemon again and report
     `Restarted`. `exec`: runs argv in `<dir>/workspace` in the machine's
     process group, output capped, timeout enforced by killing; fails
     `Fatal` when the machine is not running; `user` is ignored (say so in
     the doc comment). `expose_port`: `http://127.0.0.1:<port>/`.
     `destroy`: kills the group and removes the directory. `list`: scans
     the root.
   - Fault mode `lose_paused` (configuration): `pause` kills the group and
     removes the machine, so `get` and `resume` say `NotFound`.
   - `ProviderCheckHooks`: `timers_off` is true; `force_stop` kills the
     process group and keeps the directory, state `Stopped`.
   - Use the `nix` crate for signals and process groups (`unsafe` is
     forbidden in this workspace, including `pre_exec`; use
     `std::os::unix::process::CommandExt::process_group`).
3. **`nanode-provider-check`** (`crates/nanode-provider-check`, a library
   plus a binary). The thirteen steps of the contract's "The provider
   check", against any `Arc<dyn SandboxProvider>` + `ProviderCheckHooks`.
   - It serves its own tiny control plane (axum, WebSocket at
     `/v1/daemon/ws`) on a listener it is given, records each `hello`
     (`boot_id`, `start`), answers `welcome` with an opaque session token,
     and accepts any bearer token. The URL the daemon should dial is a
     separate setting (`--advertise-url`), because for a real vendor it
     must be a public URL that reaches this listener.
   - Each step prints `PASS`, `FAIL` (with the reason) or `SKIP` (with the
     reason; for example step 10 on a machine without a desktop), and the
     run ends with the timings of step 13 and a non-zero exit status if any
     step failed. The library returns the same as a struct so tests can
     assert on it. Later steps still run after a failure where they can;
     the machine is always destroyed at the end.
   - Step 10: "start a desktop with `exec`" means run a configured command
     that serves HTTP on a port (the real image will start noVNC); the
     check takes the command and port as settings and skips the step when
     none is given. In the local test use a one-line HTTP server.
     After `revoke_port`, "stops answering" is only checked when the
     provider can revoke (the local provider cannot; print that).
   - The binary picks the provider from `--provider local|daytona` and
     reads settings from flags or the environment. Build the `daytona` arm
     behind a function `nanode_sandbox::daytona::from_env()` that another
     implementer is writing now: declare the arm, and leave a
     `todo`-free stub that reports "not built yet" if that function does
     not exist when you finish. The orchestrator joins the two.

## How we will know it works

- An integration test runs the whole check against the local provider with
  the real `nanoded` binary (built by cargo; find it with
  `env!("CARGO_BIN_EXE_…")` or an equivalent that works across crates) and
  every step passes or is skipped for a stated reason. Step 9 must show a
  new `boot_id`; step 8 must show the same process reconnecting.
- Tests for the local provider alone: concurrent `create`, pause really
  stops the process (a counter file stops growing), `exec` on a paused
  machine fails and leaves it paused, `lose_paused`, a second provider
  value over the same root, `destroy` leaves no process behind.
- Tests for the daemon: boot file deleted after reading; environment
  scrubbed; session token saved and used on reconnect; 4401 falls back to
  a new boot file; 4410 exits; single instance.
- Tests wait by polling with a deadline, never by sleeping a fixed time;
  they bind port 0 and leave no process or directory behind.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace` pass.

## Must not

- Touch `crates/nanode-sandbox/src/daytona.rs`, `crates/nanode-fakes` or
  `crates/nanode-proto`: other implementers are in them now.
- Log a token, or put one on a command line or in the environment of a
  child process.
