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
| Harness mapping (Pi) | The daemon and the Pi harness | [harness-pi.md](harness-pi.md) |
| Harness mapping (Claude Code) | The daemon and Claude Code, for Anthropic's models | [harness-claude-code.md](harness-claude-code.md) |
| Sandbox provider | Control plane and a sandbox vendor | [sandbox-provider.md](sandbox-provider.md) |
| Capsule | Daemon, object storage and any future VM | [capsule.md](capsule.md) |
| Data model and lifecycle | Control plane and Postgres | [data-model.md](data-model.md) |
| Webhooks | GitHub and the control plane | [webhooks.md](webhooks.md) |

## Conventions shared by every contract

- **Protocol version.** Every wire contract is version `1`. The client states
  no version in a message: the server states it in `ready`. On the daemon
  protocol the daemon states it in `hello` and the control plane in
  `welcome`. A breaking change bumps the number; additive changes do not.
- **Forward compatibility.** Readers ignore unknown JSON fields and unknown
  message or event types. Writers never repurpose a field.
- **Unknown enum values.** A reader accepts a value it does not know in any
  enumerated field and falls back to a neutral behaviour instead of failing.
  Where a contract names the fallback (for example an unknown item `kind`
  renders as a generic step under its `title`), the reader uses it.
- **Optional fields.** An optional field that has no value is omitted, never
  sent as `null`. A reader treats `null` as absent. Arrays are sent empty,
  not omitted, when the field is required.
- **Identifiers.** `thread_id`, `user_id`, `turn_id`, `artifact_id`,
  `approval_id`, `boot_id` and `device_id` are UUIDs, lower-case, hyphenated.
  An opaque id is 1 to 64 ASCII characters, never empty. `item_id`,
  `terminal_id` and `task_id` are opaque ids, unique within a thread. `client_msg_id`,
  `req_id` and the daemon's request `key` are opaque ids chosen by the
  sender. `trigger_id` is an opaque string. `installation_id` is GitHub's
  integer id. A terminal `channel` (client protocol) is an unsigned 16-bit
  integer and a terminal `number` (daemon protocol) an unsigned 32-bit
  integer.
- **Sequence numbers.** `seq` is a signed 64-bit integer, per thread, starting
  at 1, with no gaps. JSON carries it as a number. An input is identified by
  the `seq` of its event; fields that hold such a number are named
  `input_seq`, `input_seqs` or `last_input_seq`.
- **Time.** Timestamps are RFC 3339 in UTC with millisecond precision, for
  example `2026-12-03T01:02:03.123Z`. Durations are integer milliseconds
  unless the field name ends in `_secs`.
- **Money.** Costs are integer micro-dollars, never floats. A cost field is
  named `<meter>_cost_usd_micros` (`model_cost_usd_micros`,
  `sandbox_cost_usd_micros`); a budget is `<scope>_budget_usd_micros`. The
  one exception is the per-row `cost_usd_micros` column of `usage_ledger`,
  whose meter is its `kind`.
- **Text.** All text is UTF-8. Offsets into streamed text count Unicode scalar
  values (Rust `char`s), not bytes and not UTF-16 units. Wherever text is cut
  (truncation, streaming windows), the cut falls on a character boundary.
- **Size limits.** One JSON message is at most 1 MiB. One durable event is at
  most 256 KiB once serialised; larger payloads are truncated by the writer or
  stored as an artifact and referenced.
- **Idempotency.** Every mutating HTTP call, WebSocket op and daemon request
  states what happens when it is repeated. Where a repeat must not act twice,
  the sender supplies a key it chose (`id` on thread creation,
  `client_msg_id` on messages, `key` on daemon requests) and the receiver
  answers a repeat with the original result.
- **Error codes.** Errors carry a stable snake_case `code` and a `message` for
  people. Each wire contract publishes its full list of codes:
  [client-protocol.md](client-protocol.md#codes) for everything a client can
  see, [daemon-protocol.md](daemon-protocol.md#codes) for the daemon. A
  reader that meets a code it does not know acts on the HTTP status or close
  code alone.
- **One control-plane instance.** The control plane runs as a single process.
  Fan-out to sockets is an in-memory queue per thread, and a thread's daemon
  and clients all connect to that process. Running more than one instance
  needs a design change and is out of scope for these contracts.
- **Secrets.** No model provider's API key, no ChatGPT token and no GitHub
  token ever enters a sandbox. No component puts one of these, a Claude
  plan's token, a Nanode token or the value of a user secret into an event,
  a delta or a capsule part. The credentials that do cross into the sandbox
  are Nanode's own short-lived tokens, the user's secrets for the harness
  environment, and, in a Claude Code thread of a user who connected their
  Claude plan, that plan's token (decision 0032). They are listed in
  [daemon-protocol.md](daemon-protocol.md). Text the agent produces can still
  contain a secret it has read; the daemon redacts known secret values from
  what it sends out, and that is best effort only (daemon-protocol.md,
  Secrets).
