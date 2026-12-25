# Engineering rules

For everyone, human or agent, who changes this repository.

## Before writing code

- **Read the [design language](design-language.md).** How code, files and screens
  are written here.
- **Read the spec**, when the task has one. It says what the change does,
  how we will know it works, and what it must not break. If it is wrong,
  say so and stop; do not quietly build something else. Once the work is
  done the spec is history (`docs/history/specs/`): what has to last goes
  into a contract, a decision or a guide.
- **Read the contract.** Wire formats and guarantees are in
  `docs/contracts/`. Code follows the contract. If the contract cannot be
  implemented as written, report it; do not improvise a different wire
  format.
- **Read current docs.** Crate and platform versions here are newer than
  most memories of them (axum 0.8, sqlx 0.9, reqwest 0.13, jsonwebtoken 12,
  rand 0.10, Rust 2024 edition). Look up the current API before using it.

## Code

- Rust for the control plane, the daemon, the command-line client and the
  fakes. Swift and SwiftUI for the iOS app. TypeScript only for harness
  extensions.
- Swift follows the same [design language](design-language.md): section 6
  for concurrency, section 10 for screens. A screen's colour is in
  [ios/colour.md](ios/colour.md) and its motion in
  [ios/motion.md](ios/motion.md); how the app is put together is decision
  [0022](decisions/0022-ios-app-architecture.md).
- Dependencies are declared once in the root `Cargo.toml` under
  `[workspace.dependencies]` and used with `workspace = true`. Prefer few,
  well-known crates. TLS is rustls, never OpenSSL.
- `unsafe` is forbidden. No `unwrap` or `expect` outside tests and the
  crates that serve them (the fakes and the end-to-end harness): the first
  line of each other crate's `lib.rs` and `main.rs` makes clippy refuse
  them. Errors carry context. Library crates use `thiserror`; binaries may
  use `anyhow` at the top.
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
- `scripts/check.sh` is clean: it runs what CI's lint job runs (`cargo
  fmt`, `clippy` with warnings as errors, the extension's types, the
  documents' links, the scripts' own tests).
- Swift is laid out by Xcode's swift-format (`ios/.swift-format`): in `ios/`,
  `xcrun swift-format format -i --recursive App AppTests UITests Widget NanodeKit`.
  CI's iOS job fails on what `lint --strict` would change.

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
- Swift: `swift test --package-path ios/NanodeKit` needs no simulator;
  `NanodeAppTests` covers the app's pure parts
  ([getting-started.md](getting-started.md), The iOS app).
- CI runs every Rust test program, as root, in three jobs side by side, and
  fails when a program was in none of them or a test skipped itself.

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
