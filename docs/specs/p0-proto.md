# Spec: `nanode-proto`, the contract types

Phase 0. Owner of the result: the orchestrator. One implementer.

## What

A library crate, `crates/nanode-proto`, holding the Rust form of every wire
contract in `docs/contracts/`: `README.md` (conventions), `events.md`,
`client-protocol.md`, `daemon-protocol.md`, `capsule.md` (the manifest), and
the thread states and error codes named in `data-model.md` and the two
protocol documents. Every other crate (control plane, daemon, command-line
client, fakes) will depend on it and none of them will define a wire type of
its own. The iOS app will be written against the same JSON, using this
crate's fixtures as test vectors.

No I/O, no async, no network or database dependency. `serde`, `serde_json`,
`uuid`, `chrono`, `thiserror`, `url` and `base64` only, unless you can show
a need.

## Shape

- `PROTOCOL_VERSION: u32 = 1`.
- **Events.** A lossless envelope and a typed view:
  - `Event { thread_id, seq, ts, type: String, turn_id: Option<Uuid>, data: serde_json::Value }`
    is what is stored and forwarded. It round-trips an event of a type this
    build does not know without losing a byte of meaning.
  - `EventData` is an enum with one variant per event type in `events.md`,
    each with a typed payload struct, plus `Unknown`. `Event::parse()` gives
    the typed view; `EventData::into_parts()` (or similar) gives `type` and
    `data` back for writing. The daemon's allowlist of event types it may
    write (events.md) is a function here, because the control plane enforces
    it.
  - Ephemeral deltas and the `caught_up` snapshot's open items.
- **Client protocol.** Request and response bodies of every REST call
  (`Thread`, `Usage`, `Me`, device registration, messages, approvals,
  artifacts, files, diff, live view, models, secrets, GitHub install URL and
  whatever else the document lists), the WebSocket ops (client to server) and
  messages (server to client) as enums tagged by `op`, terminal binary
  frames, close codes, and the error body.
- **Daemon protocol.** `DaemonToControl` and `ControlToDaemon` enums tagged
  by `t`; `hello`, `welcome` and every other message; the request and
  response envelope with typed params and results per `method` in both
  directions; the binary terminal frame codec (`encode`/`decode`, rejecting
  short frames and unknown kinds); close codes as constants.
- **Capsule.** `Manifest` and its parts, with the blob reference form
  (`sha256:<64 hex>`) as a validated newtype.
- **Shared.** Thread states, turn status, approval kinds and decisions,
  message modes, and one `codes` module listing every error code of both
  protocols as constants (and an enum where code branches on them).
- Money is `i64` micro-dollars; `seq` and `n` are `i64`; timestamps are
  `DateTime<Utc>` serialised with millisecond precision and `Z`; offsets
  count `char`s. A helper cuts a string at a character boundary to a byte or
  char limit, because every writer needs it.

## Rules from the conventions that the types must enforce

- Unknown JSON fields are ignored everywhere (never `deny_unknown_fields`).
- Unknown message, op and event types deserialise to an `Unknown` variant;
  they do not fail.
- Every enumerated string field accepts a value this build does not know.
  Pick one pattern and use it everywhere: an enum with a catch-all variant
  that keeps the original string, so a value read and written back is
  unchanged. Do not use `#[serde(other)]` where the value must survive a
  round trip.
- An optional field with no value is omitted on write and `null` is read as
  absent. Required arrays are written even when empty.
- Secrets: any struct that carries a token or a secret value has a `Debug`
  that prints `[redacted]` for it.

## How we will know it works

- `fixtures/` in the crate holds one JSON file per message, op, event type,
  request and response, written by hand from the contract documents (not
  generated from the Rust types), grouped by area. A test walks the
  directory, reads each file into its type, writes it back, and compares
  the JSON values. Every type and every enum variant has at least one
  fixture; a test fails when a variant has none.
- Tests for: unknown fields ignored; unknown types and enum values kept
  through a round trip; `null` read as absent and never written; timestamp
  format; frame codec round trip and its rejections; blob reference
  validation; the string-cutting helper on multi-byte text; `Debug`
  redaction.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`
  and `cargo test -p nanode-proto` pass.

## Must not

- Change a contract document. Where a document is ambiguous, contradicts
  another, or cannot be expressed, choose the reading that fits the rest,
  implement it, and list every such case in your report with file and
  section, so the document can be fixed. This list is as valuable as the
  code.
- Touch any other crate, or files outside `crates/nanode-proto/` and the
  root `Cargo.toml` (workspace dependencies only).
