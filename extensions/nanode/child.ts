// Whether this Pi is a subagent, and what a subagent may not use
// (docs/contracts/harness-pi.md, Subagents). The daemon refuses the same
// requests by the process that asks.

// Set in a subagent (docs/contracts/harness-pi.md, Subagents): the item id of
// the main agent's `run_subagent` call that started it. The extension then
// runs in "child mode".
export const CHILD = (process.env.NANODE_AGENT_ID ?? "") !== "";

// A fresh subagent (not a fork): its tool list is its own (`--tools`), so its
// `bash` says how its shell behaves. A fork keeps the main agent's tool text
// byte for byte (the prompt cache), and its message says how it differs.
export const FRESH_CHILD = CHILD && process.env.NANODE_AGENT_CONTEXT !== "fork";

// What a subagent gets from the tools that are the main agent's alone.
export const NOT_FOR_CHILD = "Not available to a subagent: report back to the main agent.";

const MAIN_AGENTS_TOOLS = new Set([
  "run_subagent",
  "start_thread",
  "task_start",
  "task_output",
  "task_stop",
  "request_approval",
  "open_pull_request",
  "record_screen",
  "record_setup_step",
]);

// The tools a subagent may not use. A fresh one does not even see them
// (`--tools`); a fork sees every tool, so that its tool list stays the main
// agent's byte for byte, and is refused here.
export function refusedToChild(tool: string): boolean {
  return MAIN_AGENTS_TOOLS.has(tool) || tool.startsWith("browser_") || tool.startsWith("screen_");
}
