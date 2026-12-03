# 0010 Pi version, and thinking-parameter compatibility in the proxy

Date: 2026-12-03. Status: provisional.

**Pin.** `@earendil-works/pi-coding-agent@1.7.0`. The `@mariozechner/*`
packages the ecosystem used earlier are deprecated. The plan's "Pi Durable"
is a separate experimental SDK with no RPC mode; Nanode does not use it.
Resuming works without it: Pi appends to its session file after every
message, and the research run killed Pi mid-tool, moved the file to a fresh
directory and resumed with full history.

**A Nanode turn is a whole Pi run**, ended by Pi's `agent_settled`, not by
`agent_end` (which also fires before retries and queued messages).

**Thinking parameters.** Pi 1.7.0 sends `thinking: {type: "disabled"}` when
its thinking level is off and `{type: "enabled", budget_tokens}` otherwise,
unless the model entry sets `compat.forceAdaptiveThinking`. The default
model, `claude-opus-5-5`, rejects both of the first two shapes. So:

1. Nanode's `models.json` sets `forceAdaptiveThinking` and a default
   thinking level of `medium`.
2. The model proxy has one small compatibility step for models known to
   reject the legacy shapes: it drops `thinking: {type: "disabled"}` and
   turns `{type: "enabled", …}` into `{type: "adaptive"}`. This is the only
   rewrite the proxy does, it is covered by tests, and it is switched by a
   per-model flag in the price table.

Neither has been run against the real API yet; that is the first thing to
check when the model key arrives (see NEEDS_FROM_OWNER.md).
