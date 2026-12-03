# Phase 1: the walking skeleton

One prompt, typed into the command-line client, wakes a thread, runs the
agent in a sandbox, edits a repository, pushes a branch, opens a pull
request, and streams every step back. Everything outside Nanode is a fake
that speaks the real wire protocol; the harness (Pi) and git are real.

Not in this phase: pausing, capsules and restore (3); the concurrency cap
beyond its lock, budgets, push notifications (4); desktop and artifacts
with bytes (5); terminals, webhooks, user secrets, skills (6). The code
must leave their seats empty, not design them away: the contracts already
say where they go.

## The pieces and who builds them

| Piece | Crate or path | Spec |
|---|---|---|
| Control plane: configuration, store, auth, API, client socket, daemon gateway, wake path | `crates/nanode-control` | [p1-control-core.md](p1-control-core.md) |
| Model proxy, git proxy, GitHub client, price table | `crates/nanode-control` (`model_proxy`, `git_proxy`, `github`, `pricing`) | [p1-proxies.md](p1-proxies.md) |
| Daemon: harness driver, event mapping, forwarder, git set-up, local socket; the Pi extension | `crates/nanode-daemon`, `extensions/nanode` | [p1-daemon.md](p1-daemon.md) |
| Fakes: Anthropic, Supabase Auth, GitHub (REST and git) | `crates/nanode-fakes` | [p1-fakes.md](p1-fakes.md) |
| Command-line client, end-to-end harness, the exit test | `crates/nanode-cli`, `crates/nanode-e2e` | [p1-cli-e2e.md](p1-cli-e2e.md) |

The first four are built at the same time in separate worktrees, so the
seams between them are fixed here and in code the orchestrator wrote first
(`crates/nanode-control/src/{tokens,seams,config}.rs` and the signatures in
the placeholder modules). Do not change a seam without saying so in your
report; build against it as written.

## The path of one prompt

1. The client signs in at Supabase Auth (password grant) and holds a JWT.
2. `POST /v1/threads` with a repository and a first message. The control
   plane appends `thread.created` and `message.user`, and starts the wake.
3. Wake: under the user's advisory lock the thread moves `cold → waking`,
   its generation is bumped, a `sandboxes` row is written, then
   `provider.create`, a boot token is minted, `provider.start_daemon`.
4. The daemon dials `/v1/daemon/ws` with the boot token and sends `hello`.
   The control plane marks the boot token used, answers `welcome` with the
   session, proxy and git tokens and the thread's configuration, and, there
   being no capsule, moves the thread `waking → active` once the daemon's
   first `status` reports the harness running.
5. The daemon writes git configuration, clones the repository through the
   git proxy into the workspace, starts its forwarder and Pi.
6. The control plane sends the inputs above the daemon's mark. The daemon
   turns each into a Pi `prompt`; Pi calls the forwarder; the forwarder
   calls the model proxy with the proxy token; the proxy swaps in the real
   key, forwards to the model API, streams the answer back and meters it.
7. Pi's events become Nanode events and deltas. The control plane numbers
   and stores the events, fans them out to subscribed clients, coalesces
   deltas.
8. The agent commits and pushes with plain git (through the git proxy),
   then calls the `open_pull_request` tool; the extension asks the daemon,
   the daemon sends `pr.open`, the control plane opens the pull request at
   GitHub and appends `artifact.created` (kind `pull_request`).
9. `turn.completed` arrives; the control plane adds `usage` from its ledger.

## Configuration

Every setting is an environment variable, read once into
`nanode_control::config::Config`. The table of names is in
`docs/research/platform.md` ("Environment variables"); phase 1 adds:

| Variable | Meaning |
|---|---|
| `NANODE_ENV` | Label value for sandboxes (`dev`, `test`, `prod`) |
| `NANODE_SANDBOX_PROVIDER` | `local` or `daytona` |
| `NANODE_ALLOW_INSECURE_LOCAL_PROVIDER` | Must be `1` to use `local` |
| `NANODE_LOCAL_SANDBOX_ROOT`, `NANODE_LOCAL_DAEMON_BIN`, `NANODE_LOCAL_PI_BIN`, `NANODE_LOCAL_EXTENSION_DIR`, `NANODE_LOCAL_CHROMIUM_BIN` | The local provider's settings |
| `NANODE_SANDBOX_IMAGE`, `NANODE_SANDBOX_SIZE` | Passed to `SandboxSpec` |
| `NANODE_DEFAULT_MODEL` | Default `claude-opus-5-5` |

Tests never set process environment variables; they build a `Config` value.

## Rules that cut across the pieces

- **The model key never enters a sandbox.** It lives in `Config`, is used
  only by the model proxy, and has a redacting `Debug`. The exit test
  proves the fake model API saw the real key and the sandbox side never
  held it.
- **No GitHub token enters a sandbox.** Git goes through the git proxy with
  the git token; the pull request is opened by the control plane.
- **Wire types come from `nanode-proto`.** If a type is missing there, add
  it there (with a fixture), not locally.
- **The control plane is a library first.** `nanode_control::build(config,
  deps)` returns the router and its background tasks so a test can serve it
  on port 0 inside the test process; the binary is a thin `main`.
- **Postgres is real in tests.** `NANODE_TEST_DATABASE_URL` names a server;
  each test creates its own database, runs the migrations, and drops it.
  Start one locally with `scripts/dev-db.sh`.

## The exit test

`cargo test -p nanode-e2e walking_skeleton` (fakes only; the test name and
output say so):

- starts the three fakes, a control plane on port 0 with the local provider
  and the real `nanoded`, with Pi from `harness/node_modules`;
- seeds a repository in the fake GitHub with one file;
- runs the real `nanode` binary: sign in, then `nanode run --repo acme/web
  --json "<a prompt carrying a fake-model script>"`;
- asserts: the fake GitHub holds a new branch whose head commit changes the
  file as scripted, and one open pull request from that branch; the
  client's output shows, in `seq` order with no gap, `thread.created`,
  `message.user`, `thread.state` (to `waking`, to `active`), `turn.started`,
  items for the model's text and each tool call, `artifact.created`
  (`pull_request`), `turn.completed` with `status: completed` and non-zero
  `usage` equal to what the fake model reported; deltas arrived for the
  text item; the fake model saw the configured key on every call and never
  a Nanode token; nothing under the sandbox's directory contains the model
  key or a GitHub token; a push straight to the default branch by the same
  agent is rejected with `approval_required`.
