//! What the fake knows of the provider: its API versions, its models with
//! what each refuses, and its beta features.

use std::collections::BTreeMap;

/// `anthropic-version` values the provider has published.
pub const KNOWN_VERSIONS: &[&str] = &["2023-01-01", "2023-06-01", "2026-10-21"];

/// What the provider refuses for one model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRules {
    /// The largest `max_tokens`.
    pub max_output_tokens: u64,
    /// `thinking: {type: "disabled"}` is a 400.
    pub rejects_disabled_thinking: bool,
    /// `thinking: {type: "enabled", budget_tokens}` is a 400.
    pub rejects_budget_thinking: bool,
    /// `temperature`, `top_p`, `top_k` are a 400.
    pub rejects_sampling: bool,
    /// A conversation ending with an assistant message is a 400.
    pub rejects_prefill: bool,
    /// `tool_choice` of type `any` or `tool` is a 400.
    pub rejects_forced_tool_choice: bool,
}

impl ModelRules {
    /// The current models: every rule on.
    pub fn current() -> Self {
        Self {
            max_output_tokens: 128_000,
            rejects_disabled_thinking: true,
            rejects_budget_thinking: true,
            rejects_sampling: true,
            rejects_prefill: true,
            rejects_forced_tool_choice: true,
        }
    }

    /// An older model that accepts the legacy shapes.
    pub fn legacy() -> Self {
        Self {
            max_output_tokens: 64_000,
            rejects_disabled_thinking: false,
            rejects_budget_thinking: false,
            rejects_sampling: false,
            rejects_prefill: false,
            rejects_forced_tool_choice: false,
        }
    }
}

/// The models the fake knows by default and their rules.
pub fn default_models() -> BTreeMap<String, ModelRules> {
    let mut m = BTreeMap::new();
    for id in ["claude-opus-5-5", "claude-sonnet-5-5", "claude-fable-5-2"] {
        m.insert(id.to_owned(), ModelRules::current());
    }
    m.insert(
        "claude-haiku-5-5".to_owned(),
        ModelRules {
            // Accepted at effort `high` or below; the fake does not model effort.
            rejects_disabled_thinking: false,
            rejects_forced_tool_choice: false,
            ..ModelRules::current()
        },
    );
    m.insert("claude-haiku-4-5".to_owned(), ModelRules::legacy());
    m
}

/// `anthropic-beta` values the fake accepts by default. Guess: the
/// provider's full list is not published in one place; these are the ones
/// its documentation and Pi 1.7.0 name.
pub fn default_betas() -> Vec<String> {
    [
        "cache-diagnosis-2026-04-07",
        "code-execution-2025-08-25",
        "compact-2026-01-12",
        "context-1m-2025-08-07",
        "context-management-2025-06-27",
        "fast-mode-2026-02-01",
        "files-api-2025-04-14",
        "fine-grained-tool-streaming-2025-05-14",
        "inline-tools-2026-09-15",
        "interleaved-thinking-2025-05-14",
        "mcp-client-2025-11-20",
        "message-threads-2026-08-12",
        "mid-conversation-output-config-2026-07-01",
        "mid-conversation-system-clear-at-2026-08-21",
        "prompt-caching-2024-07-31",
        "server-side-fallback-2026-07-01",
        "skills-2025-10-02",
        "task-budgets-2026-03-13",
        "thinking-binding-controls-2026-08-01",
        "thinking-display-updates-2026-08-18",
        "token-efficient-tools-2025-02-19",
    ]
    .map(String::from)
    .to_vec()
}
