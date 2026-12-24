//! Claude Code as the agent's harness (decision 0032;
//! `docs/contracts/harness-claude-code.md`).
//!
//! The core drives one harness engine: inputs, turns, items, approvals and
//! liveness, in the vocabulary of Pi's RPC (`harness-pi.md`). This module
//! is the adapter that lets the unmodified `claude` binary sit behind that
//! engine:
//!
//! - [`Translator`] turns the engine's commands (`get_state`, `prompt`,
//!   `clear_queue`, `abort`) into Claude Code's stream-json input and
//!   control requests, and Claude Code's stream-json output into the
//!   engine's records (`agent_start`, `message_*`, `tool_execution_*`,
//!   `response`, ...), plus the few things only Claude Code says
//!   ([`Heard`]): a permission request, the plan's limit, a refused token,
//!   the end of what it was given.
//! - [`Plan`] decides which credential a `claude` process starts with and
//!   what the end of a run on the plan means (decision 0032, rule 4).
//! - [`launch`] builds the command line, the environment and what
//!   `claude` reads on its descriptors: the plan's token and the MCP
//!   configuration of Nanode's tools (`mcp.rs`).
//!
//! Nothing here does I/O but [`find_transcript`]; nothing here logs.

mod launch;
mod plan;
mod translator;

pub use launch::{Start, find_transcript, launch, project_name};
pub use plan::{BeforeRun, CONTINUE_ON_KEY, CONTINUE_ON_KEY_REFUSED, Plan, RunEnd, Why};
pub use translator::{Heard, Permission, Translator, allow, deny, interrupt};

/// The name of Nanode's MCP server in `--mcp-config`.
pub const MCP_SERVER: &str = "nanode";
