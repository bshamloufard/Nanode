# Engineering rules

For everyone, human or agent, who changes this repository.

## Before writing code

- **Read the [design language](design-language.md).** How code, files and screens
  are written here.
- **Read the spec.** Every task has a short spec in `docs/history/specs/`. It says
  what the change does, how we will know it works, and what it must not
  break. If the spec is wrong, say so and stop; do not quietly build
  something else.
- **Read the contract.** Wire formats and guarantees are in
  `docs/contracts/`. Code follows the contract. If the contract cannot be
  implemented as written, report it; do not improvise a different wire
  format.
- **Read current docs.** Crate and platform versions here are newer than
  most memories of them (axum 0.8, sqlx 0.9, reqwest 0.13, jsonwebtoken 12,
  rand 0.10, Rust 2024 edition). Look up the current API before using it.

## Code

- Rust for the control plane, the daemon, the client and the fakes.
  TypeScript only for harness extensions.
- Dependencies are declared once in the root `Cargo.toml` under
  `[workspace.dependencies]` and used with `workspace = true`. Prefer few,
  well-known crates. TLS is rustls, never OpenSSL.
- `unsafe` is forbidden. No `unwrap` or `expect` on anything that can fail
  at run time outside tests; errors carry context. Library crates use
  `thiserror`; binaries may use `anyhow` at the top.
- Async is tokio. Nothing blocks the runtime: file and process work goes
  through tokio's APIs or `spawn_blocking`.
- Logging is `tracing` with fields, not formatted strings. Never log a
  token, key, secret, signed URL, or message text. Log ids.
- Every external base URL and credential comes from the environment (see
  `.env.example`), so tests can point at fakes. No vendor URL is hard-coded
  outside a default.
- Time, randomness and ids that tests need to control are passed in, not
  read from globals deep in the code.
- Comments say why, not what. Public items have a doc comment.
- `cargo fmt` and `cargo clippy --all-targets -- -D warnings` are clean.

## Tests

- A change is done when its test passes, not when it compiles.
- Unit tests live beside the code. Tests that need Postgres read
  `NANODE_TEST_DATABASE_URL` (start one with `scripts/dev-db.sh`), create
  their own database, and drop it. Tests that need a vendor use the fake in
  `crates/nanode-fakes`.
- Tests bind port 0 and use temporary directories; they run in parallel and
  leave nothing behind.
- No sleeping for a fixed time to wait for something. Poll with a deadline.
- A test that only passes against a fake says so in its name or doc.

## Secrets

The repository is public. Never commit a key, token, password, private key
or real `.env` file, including in tests, fixtures, logs and docs. Fakes
generate their keys at run time. Dummy values say they are dummies
(`nanode-dummy-…`, `sk-ant-fake-…`).

## Git

- One worktree per agent. Stay in yours.
- Commit only the files you changed, by name (`git add path …`, never
  `git add -A` in a shared tree). No `git stash`, `git reset --hard`,
  `git clean`, rebase or force-push. Never rewrite another commit.
- Small commits with a message that says what and why.
- Do not push and do not open pull requests; the orchestrator integrates.

## Reporting back

End with a short report: what you built, how you verified it (the exact
commands and their result), what is not done or not verified, and anything
in the spec or contract that turned out wrong. Say plainly when something
does not work. A known gap reported is fine; a hidden one is not.
