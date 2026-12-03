# Nanode contracts

These documents are the interfaces between Nanode's parts. They are owned by
the orchestrator; a change here is a decision and is recorded in
`docs/decisions/`. The Rust types in `crates/nanode-proto` are the executable
form of the wire contracts, and the two must agree. When they differ, the
Rust types and their tests win and the document is fixed.

| Contract | Between | Document |
|---|---|---|
| Event schema | Everything that reads or writes a thread's history | [events.md](events.md) |
| Client protocol | Phone or command-line client and the control plane | [client-protocol.md](client-protocol.md) |
| Daemon protocol | In-VM daemon and the control plane | [daemon-protocol.md](daemon-protocol.md) |
| Sandbox provider | Control plane and a sandbox vendor | [sandbox-provider.md](sandbox-provider.md) |
| Capsule | Daemon, object storage and any future VM | [capsule.md](capsule.md) |
| Data model and lifecycle | Control plane and Postgres | [data-model.md](data-model.md) |

## Conventions shared by every contract

- **Protocol version.** Every wire contract is version `1`. A peer states the
  version it speaks in its first message. A breaking change bumps the number;
  additive changes do not.
- **Forward compatibility.** Readers ignore unknown JSON fields and unknown
  message or event types. Writers never repurpose a field.
- **Identifiers.** `thread_id`, `user_id`, `turn_id`, `artifact_id`,
  `approval_id` and `boot_id` are UUIDs, lower-case, hyphenated. `item_id` and
  `terminal_id` are opaque strings of at most 64 ASCII characters, unique
  within a thread.
- **Sequence numbers.** `seq` is a signed 64-bit integer, per thread, starting
  at 1, with no gaps. JSON carries it as a number.
- **Time.** Timestamps are RFC 3339 in UTC with millisecond precision, for
  example `2026-12-03T01:02:03.123Z`. Durations are integer milliseconds
  unless the field name ends in `_secs`.
- **Money.** Costs are integer micro-dollars (`*_usd_micros`), never floats.
- **Text.** All text is UTF-8. Offsets into streamed text count Unicode scalar
  values (Rust `char`s), not bytes and not UTF-16 units.
- **Size limits.** One JSON message is at most 1 MiB. One durable event is at
  most 256 KiB once serialised; larger payloads are truncated by the writer or
  stored as an artifact and referenced.
- **Secrets.** No contract message, event, or capsule part may carry a model
  key, a user secret, or a git credential that outlives the session. The
  places where a short-lived credential crosses a boundary are listed in the
  contract that defines the crossing.
