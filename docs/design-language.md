# Nanode's design language

How code, files and screens are written here, so that any file reads as if one person wrote all of them.
Every rule comes from code that already does it well; the file named is the one to copy. What the product
promises is in `contracts/`, why is in `decisions/`, and process, tests and secrets are in `engineering.md`.

## 1. Four principles

1. **One place for each fact.** A limit, colour, duration, query or variable name is written once and imported.
2. **Pure logic apart from I/O.** What decides is a plain type with no clock, socket or database; what acts calls it.
   Copy: `nanode-daemon/src/capsule/schedule.rs` (a queue as a small generic type),
   `nanode-cli/src/log.rs` (`ThreadLog`), `ios/App/ViewState/Machine/MachineRows.swift`.
3. **Fast because it does less.** Say in a comment what a trick saves and how it was measured. An unmeasured trick
   is not an optimisation.
4. **No abstraction with one user.** The second copy is a question; the third is a shared type.

## 2. Names

| Thing | Rule | Example |
|---|---|---|
| Module, file | A noun for what it owns, never a phase, "utils" or "helpers" | `outbox.rs`, `pricing.rs` |
| Type | What it is, no "Manager" or "Impl" | `Schedule`, `ThreadGrant` |
| Function | A verb, or the question it answers | `ack`, `is_full`, `same_as` |
| Outcome of an operation | An enum with a variant for each thing that can happen, not a `bool` | `EventOutcome` in `log.rs` |
| Error | `ThingError` | `StoreError`, `TokenError`, `ProviderError` |
| Row of a table | `ThingRow` | `ThreadRow` |
| Test | A sentence that is true when it passes | `asks_during_a_write_become_one_more_write` |
| Swift test | The same, in camel case | `countsDownInWholeMinutesThenSeconds` |

Plain English. If a name needs "and", it is two things.

## 3. Files and modules

- `foo.rs` beside `foo/`. No `mod.rs`, except `tests/common/mod.rs`, which cargo needs.
- Every file opens with `//!`: what it owns, the rule it keeps, and the contract section it implements.
  Copy: `nanode-control/src/seams.rs`.
- Order in a file: module doc, imports, constants, public types, their `impl`s, private helpers, tests.
- About 600 lines without tests is a sign to split, along what the parts own, not by size.
- Tests sit at the end of the file; past about 200 lines they move to `foo/tests.rs`. Whole-program tests are in `tests/`,
  named after behaviour (`sleep.rs`), never after a phase.
- Visibility is the narrowest that compiles. `pub(super)` inside a module tree, `pub(crate)` inside a crate, `pub`
  only for what another crate or `tests/` uses: rustc finds dead code only behind the first two.
- Layers point one way: `nanode-proto` knows nothing; `store` holds all SQL; services call `store`;
  routes and sockets call services. Two sides that must not know each other meet at a trait in `seams.rs`.

## 4. Types and construction

- Wire types live in `nanode-proto` and nowhere else, with a fixture for each. The Swift port decodes the same fixtures.
  Enumerated strings use `string_enum!`, messages `tagged_union!`: unknown values are kept, never dropped.
- `new` builds; `start` builds something that runs (binds, spawns); `from_env` / `from_lookup` read configuration.
  `Default` for ordinary limits, `with_limits` for a test's (`outbox.rs`). No builders: a params struct with
  `..Default::default()` reads better (`StartParams`, `tasks.rs`).
- More than about five arguments is a struct.
- A credential is a `Secret`, whose `Debug` prints `[redacted]`.
- What is started is stopped by its owner: a handle with `shutdown().await`, and `Drop` as the safety net.
  Copy: `Served` in `nanode-fakes/src/serve.rs`.

## 5. Errors

- Libraries: `thiserror`, one enum per module, a doc comment on every variant that says when it happens and what the caller answers.
  Copy: `GateError` in `seams.rs`.
- Binaries and the CLI: `anyhow` at the top, with context.
- What a client sees is `ApiError` (`nanode-control/src/error.rs`), built by a named constructor (`ApiError::thread_not_found()`).
  The cause goes to the log, a stable code to the client.
- No `unwrap` or `expect` outside tests. For what cannot happen: `unwrap_or_else(|_| unreachable!("why"))`.
- A mutex is locked through the crate's `sync::lock`: a panic elsewhere does not take the program down.

## 6. Async

- Nothing blocks the runtime. File walks, `/proc`, hashing and compression go through `spawn_blocking`.
- A `std::sync::Mutex` for a short critical section, never held across `.await`. Tokio's only when it must be.
- Every queue is bounded, and its doc comment says what happens when it is full.
- Every wait has a deadline. Cancellation is a `watch` channel or a dropped handle, not a flag that is polled.
- State with many writers belongs to one task that owns it and takes messages, or to a compare-and-swap in Postgres
  (decision 0009). Not both.
- Swift: `Sendable` value types across actors, `nonisolated` for pure files, time through `EngineClock`
  (`NanodeClient/Clock.swift`) so a test can drive it.

## 7. Constants and settings

- A named constant with its unit and its reason; `Duration`, not a number of seconds. No bare literal for a limit.
- A limit the other side can see is in the contract and in `nanode-proto`. Both sides import it.
- An environment variable is read in `config.rs`, listed in `config/vars.rs` and explained in `.env.example`.
  Tests fail when the three disagree.
- SQL is in `store/`. An index or default is a new migration; an old one is never edited.

## 8. Comments

- Say why, not what. State the rule and cite its source: `(daemon-protocol.md, Codes)`, `(decision 0015)`.
  Cite contracts and decisions; do not cite specs, reports, phases or reviews, which are history.
- Every public item has a doc comment, one sentence where one will do.
- A comment that explains a clever line is a request for a plainer line.
- No commented-out code, no change log in comments: git has both.

## 9. Tests

- Wait for the condition, with a deadline and a message that says what was awaited. Never sleep a fixed time.
  A limit says "broken", not "slow": generous.
- Port 0, temporary directories, one database per test; nothing left behind.
- Vendors are faked at the wire (`nanode-fakes`), so production code is what runs. A test that proves something only against a
  fake says so in its name or doc.
- A flaky test is a bug report. `random_interleavings…` was flaky because the queue was wrong (`f9aa898e`).

## 10. Screens

Colour is in `ios/colour.md` and motion in `ios/motion.md`; this is the summary.

- **A screen writes no numbers.** Corners, spacing, sizes and shadows are `Radius`, `Spacing`, `Layout`, `elevation()`
  (`DesignSystem/Tokens/Tokens.swift`); text is `.type(…)` (`Tokens/Typography.swift`); colour is `Palette` and `Tone`; time is `Motion`.
  A missing value is added there, with a sentence on what it is for.
- **Every control is one of four:** action, icon button, row, bare pressable (`Buttons.swift`). They share one press.
- **One component for each idea:** `EmptyState`, `GlassSheet`, `ScreenHeader`, `Toast`. A component takes values and closures and knows
  no model. Copy: `EmptyState.swift`.
- **Views draw; they do not decide.** `Model/` turns the log into `ViewState/` values, which are pure and tested; `Screens/` shows them.
  A subject has the same folder name in `Model/`, `ViewState/` and `AppTests/`. Nothing under the screens may use one:
  the tests compile those folders whole and no screen. What the widget shares is the folders its target lists in `project.yml`.
- **Motion says something is happening.** What moves every frame is read only by the view that moves; loops run in Core Animation;
  shadows come from outlines; Reduce Motion always has an answer (decision 0029).
- **Accessibility is part of the component:** label, hint, traits and a 44 pt target. Copy: `NowRow.swift`.
- **Words are plain and short**, and never claim that Nanode checked what only the agent said (decision 0020).

## 11. Speed

- **Measure, change, measure.** A change made for speed says in its commit what was measured, how, and both numbers.
  Benchmarks of the hot paths are in each crate's `benches/`; a phone, not the simulator, decides about frames.
- **The hot paths are** a streamed delta, a durable event and a terminal frame, from the machine to the phone's screen.
  On them: parse once, serialise once, share the bytes, and make no database round trip that another could carry.
- **Work is proportional to what changed**, never to how long the thread is.
- **Idle costs nothing.** A timer that polls needs a reason in its comment; prefer to be woken.
- Off the hot paths, the plainer code wins.

## 12. Scripts, SQL and TypeScript

- A script starts with what it does, `Usage`, `Environment` and `Needs`; `set -euo pipefail`; `--help` prints that header.
  Shared functions are in `scripts/lib/`. An env file is read as data, never sourced.
- A check too long for one readable line is a file, not a quoted string.
- `extensions/` declares tools and forwards; the logic is in the daemon, once, for both harnesses.

## 13. Before you commit

`scripts/check.sh` is clean, the tests of what you touched pass, the contract and the code agree, and a decision that
changed has a new record instead of an edited one.
