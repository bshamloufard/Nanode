# 0007 Default model for the in-app agent

Date: 2026-12-03. Status: provisional; the plan leaves this to the
orchestrator until the owner says otherwise.

The agent defaults to `claude-opus-5-5`: the current Opus, strong at long
agentic coding work, at $4 and $20 per million tokens. It is set by
`NANODE_DEFAULT_MODEL`, per user in settings, and per thread at creation.

The proxy passes requests through to the Anthropic Messages API and does not
rewrite them, so any model the harness can drive works. The price table used
for metering is configuration, not code.
