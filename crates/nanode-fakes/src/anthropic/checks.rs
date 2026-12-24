//! What the provider refuses: the checks of a request's headers and body.

use axum::body::Bytes;
use axum::http::HeaderMap;
use serde_json::Value;

use super::Shared;
use super::models::{KNOWN_VERSIONS, ModelRules};
use super::respond::ApiError;
use crate::http::header_str;

/// Headers, version and beta checks shared by both endpoints.
pub(super) fn check_headers(s: &Shared, headers: &HeaderMap) -> Result<String, ApiError> {
    match header_str(headers, "x-api-key") {
        None => return Err(ApiError::new(401, "x-api-key header is required")),
        Some(k) if !s.accepts(k) => return Err(ApiError::new(401, "invalid x-api-key")),
        Some(_) => {}
    }
    // Guess: the exact wording of the two version messages.
    let version = header_str(headers, "anthropic-version")
        .ok_or_else(|| ApiError::invalid("anthropic-version: header is required"))?;
    if !KNOWN_VERSIONS.contains(&version) {
        return Err(ApiError::invalid(format!(
            "anthropic-version: {version:?} is not a valid version"
        )));
    }
    let unknown: Vec<&str> = headers
        .get_all("anthropic-beta")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|b| !b.is_empty() && !s.cfg.betas.iter().any(|k| k == b))
        .collect();
    if !unknown.is_empty() {
        return Err(ApiError::invalid(format!(
            "Unexpected value(s) `{}` for the `anthropic-beta` header.",
            unknown.join(", ")
        )));
    }
    Ok(version.to_owned())
}

/// The body as a JSON object.
pub(super) fn parse_body(body: &Bytes) -> Result<serde_json::Map<String, Value>, ApiError> {
    // Guess: the wording of the provider's parse error.
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err(ApiError::invalid("The request body must be a JSON object.")),
        Err(e) => Err(ApiError::invalid(format!(
            "There was an error parsing the body: {e}"
        ))),
    }
}

/// `model`, checked against the known models.
pub(super) fn model_rules<'a>(
    s: &'a Shared,
    body: &serde_json::Map<String, Value>,
) -> Result<(String, &'a ModelRules), ApiError> {
    let model = match body.get("model") {
        None => return Err(ApiError::invalid("model: Field required")),
        Some(Value::String(m)) => m.clone(),
        Some(_) => return Err(ApiError::invalid("model: Input should be a valid string")),
    };
    let rules = s
        .cfg
        .models
        .get(&model)
        .ok_or_else(|| ApiError::new(404, format!("model: {model}")))?;
    Ok((model, rules))
}

/// The checks of a Messages body. Returns the messages and whether to stream.
pub(super) fn check_messages_body(
    body: &serde_json::Map<String, Value>,
    model: &str,
    rules: &ModelRules,
    version: &str,
    need_max_tokens: bool,
) -> Result<(Vec<Value>, bool), ApiError> {
    if need_max_tokens {
        let max = match body.get("max_tokens") {
            None => return Err(ApiError::invalid("max_tokens: Field required")),
            Some(v) => v
                .as_u64()
                .ok_or_else(|| ApiError::invalid("max_tokens: Input should be a valid integer"))?,
        };
        if max < 1 {
            return Err(ApiError::invalid(
                "max_tokens: must be greater than or equal to 1",
            ));
        }
        if max > rules.max_output_tokens {
            return Err(ApiError::invalid(format!(
                "max_tokens: {max} > {}, which is the maximum allowed number of output tokens for {model}",
                rules.max_output_tokens
            )));
        }
    }
    let stream = match body.get("stream") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ApiError::invalid("stream: Input should be a valid boolean")),
    };
    let messages = match body.get("messages") {
        None => return Err(ApiError::invalid("messages: Field required")),
        Some(Value::Array(m)) => m.clone(),
        Some(_) => return Err(ApiError::invalid("messages: Input should be a valid list")),
    };
    if messages.is_empty() {
        return Err(ApiError::invalid("messages: at least one message is required"));
    }
    for (i, m) in messages.iter().enumerate() {
        let role = m.get("role").and_then(Value::as_str);
        if !matches!(role, Some("user" | "assistant" | "system")) {
            return Err(ApiError::invalid(format!(
                "messages.{i}.role: Input should be 'user', 'assistant' or 'system'"
            )));
        }
        if !matches!(m.get("content"), Some(Value::String(_) | Value::Array(_))) {
            return Err(ApiError::invalid(format!(
                "messages.{i}.content: Input should be a valid string or list"
            )));
        }
    }
    if messages[0].get("role").and_then(Value::as_str) != Some("user") {
        return Err(ApiError::invalid(
            "messages: first message must use the \"user\" role",
        ));
    }
    check_tool_pairs(&messages)?;
    let last_role = messages
        .iter()
        .rev()
        .filter_map(|m| m.get("role").and_then(Value::as_str))
        .find(|r| *r != "system");
    if rules.rejects_prefill && last_role == Some("assistant") {
        return Err(ApiError::invalid(
            "This model does not support assistant message prefill. The conversation must end with a user message.",
        ));
    }
    if let Some(thinking) = body.get("thinking") {
        let kind = thinking.get("type").and_then(Value::as_str).unwrap_or_default();
        let refused = match kind {
            "disabled" => rules.rejects_disabled_thinking,
            "enabled" => rules.rejects_budget_thinking,
            "adaptive" => false,
            other => {
                return Err(ApiError::invalid(format!(
                    "thinking.type: Input tag '{other}' found using 'type' does not match any of the expected tags: 'adaptive', 'disabled', 'enabled'"
                )));
            }
        };
        if refused {
            return Err(ApiError::invalid(format!(
                "\"thinking.type.{kind}\" is not supported for this model. Use \"thinking.type.adaptive\" and \"output_config.effort\" to control thinking behavior."
            )));
        }
        if kind == "enabled" {
            let budget = thinking.get("budget_tokens").and_then(Value::as_u64).unwrap_or(0);
            let max = body.get("max_tokens").and_then(Value::as_u64).unwrap_or(u64::MAX);
            if budget < 1024 {
                return Err(ApiError::invalid(
                    "thinking.enabled.budget_tokens: Input should be greater than or equal to 1024",
                ));
            }
            if budget >= max {
                return Err(ApiError::invalid(
                    "`max_tokens` must be greater than `thinking.budget_tokens`.",
                ));
            }
        }
    }
    for p in ["temperature", "top_p", "top_k"] {
        if body.contains_key(p) && (rules.rejects_sampling || version == "2026-10-21") {
            // Guess: the provider's wording.
            return Err(ApiError::invalid(format!(
                "`{p}` is not supported for this model."
            )));
        }
    }
    let forced = body
        .get("tool_choice")
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|t| matches!(t, "any" | "tool"));
    if forced && rules.rejects_forced_tool_choice {
        return Err(ApiError::invalid(
            "tool_choice: type \"tool\" and \"any\" are not supported for this model.",
        ));
    }
    Ok((messages, stream))
}

/// Every `tool_use` must be answered in the next turn and every
/// `tool_result` must answer the turn before. Consecutive user or assistant
/// messages are one turn, as the provider merges them.
fn check_tool_pairs(messages: &[Value]) -> Result<(), ApiError> {
    struct Turn<'a> {
        role: &'a str,
        first: usize,
        blocks: Vec<(usize, usize, &'a Value)>,
    }
    let mut turns: Vec<Turn<'_>> = Vec::new();
    for (i, m) in messages.iter().enumerate() {
        let role = m.get("role").and_then(Value::as_str).unwrap_or_default();
        let blocks: Vec<(usize, usize, &Value)> = match m.get("content") {
            Some(Value::Array(b)) => b.iter().enumerate().map(|(j, b)| (i, j, b)).collect(),
            _ => Vec::new(),
        };
        match turns.last_mut() {
            Some(t) if t.role == role && role != "system" => t.blocks.extend(blocks),
            _ => turns.push(Turn {
                role,
                first: i,
                blocks,
            }),
        }
    }
    let ids = |t: &Turn<'_>, kind: &str, field: &str| -> Vec<String> {
        t.blocks
            .iter()
            .filter(|(_, _, b)| b.get("type").and_then(Value::as_str) == Some(kind))
            .filter_map(|(_, _, b)| b.get(field).and_then(Value::as_str).map(str::to_owned))
            .collect()
    };
    for (n, turn) in turns.iter().enumerate() {
        let next = turns.get(n + 1);
        let uses = ids(turn, "tool_use", "id");
        if !uses.is_empty() {
            let answered = next
                .map(|t| ids(t, "tool_result", "tool_use_id"))
                .unwrap_or_default();
            let missing: Vec<&str> = uses
                .iter()
                .filter(|u| !answered.contains(u))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                return Err(ApiError::invalid(format!(
                    "messages.{}: `tool_use` ids were found without `tool_result` blocks immediately after: {}. Each `tool_use` block must have a corresponding `tool_result` block in the next message.",
                    turn.first,
                    missing.join(", ")
                )));
            }
        }
        let previous_uses = n
            .checked_sub(1)
            .map(|p| ids(&turns[p], "tool_use", "id"))
            .unwrap_or_default();
        for (i, j, b) in &turn.blocks {
            if b.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or_default();
            if !previous_uses.iter().any(|u| u == id) {
                return Err(ApiError::invalid(format!(
                    "messages.{i}.content.{j}: unexpected `tool_use_id` found in `tool_result` blocks: {id}. Each `tool_result` block must have a corresponding `tool_use` block in the previous message."
                )));
            }
        }
    }
    Ok(())
}
