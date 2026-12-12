//! Encrypted reasoning that OpenAI will not take back (decision 0033;
//! daemon-protocol.md, Model proxy).
//!
//! Pi asks OpenAI for `reasoning.encrypted_content` and sends each earlier
//! reasoning item back with the next call, so the model keeps its chain of
//! thought with `store: false` (harness-pi.md). OpenAI encrypts that
//! content for the account that made it: replayed under another one (a
//! ChatGPT plan's items sent on the user's API key once the plan is used
//! up, or the key's items once the plan is back), OpenAI answers 400
//! `invalid_encrypted_content`, "The encrypted content … could not be
//! verified. Reason: Encrypted content organization_id did not match the
//! target organization." (openai/codex issues 3942, 12934, 53713; older
//! answers have the same message and a `null` code). Codex itself treats
//! the error as final, and the thread is stuck. From GPT-6.2 on, OpenAI
//! drops such items itself instead of refusing the call (pi-ai's
//! `appendReasoningRemovals`), so nothing here happens for those models.
//!
//! Which account made an item cannot be read from it, so the proxy does not
//! guess: when OpenAI refuses a call's reasoning, the proxy sends the same
//! call once more without its encrypted reasoning items ([`without`]),
//! before any byte of the answer has reached the sandbox. The model loses
//! the hidden reasoning of earlier turns; the visible transcript, the tool
//! calls and their results are all kept. A reasoning item is removed whole,
//! since one kept without its `encrypted_content` is refused as missing it
//! when nothing is stored at OpenAI (openai/codex issue 25290), and the
//! `id` of each tool call is removed with them, since OpenAI checks that a
//! tool call whose id it issued alongside a reasoning item comes with it
//! (pi-ai does the same when it replays another model's calls).

use bytes::Bytes;
use serde_json::Value;

/// The input items that carry encrypted model state.
const ENCRYPTED_ITEMS: &[&str] = &["reasoning", "compaction"];
/// The input items whose ids OpenAI pairs with a reasoning item.
const PAIRED_ITEMS: &[&str] = &["function_call", "custom_tool_call"];

/// Whether an error object says OpenAI refused the encrypted content
/// replayed in the call.
pub(super) fn refused(error: &Value) -> bool {
    if error.get("code").and_then(Value::as_str) == Some("invalid_encrypted_content") {
        return true;
    }
    error
        .get("message")
        .and_then(Value::as_str)
        .is_some_and(|m| m.contains("encrypted content") && m.contains("could not be verified"))
}

/// Whether an error answer's body says so.
pub(super) fn refused_answer(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .ok()
        .as_ref()
        .and_then(|v| v.get("error"))
        .is_some_and(refused)
}

/// The Responses request `body` without its encrypted reasoning items, and
/// without the ids of its tool calls; `None` when it has no such item, so
/// sending it again would change nothing.
pub(super) fn without(body: &[u8]) -> Option<Bytes> {
    let mut json: Value = serde_json::from_slice(body).ok()?;
    let input = json.get_mut("input")?.as_array_mut()?;
    let before = input.len();
    input.retain(|item| {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        !(ENCRYPTED_ITEMS.contains(&kind) && item.get("encrypted_content").is_some_and(|c| !c.is_null()))
    });
    if input.len() == before {
        return None;
    }
    for item in input.iter_mut() {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        if PAIRED_ITEMS.contains(&kind)
            && let Some(item) = item.as_object_mut()
        {
            item.remove("id");
        }
    }
    serde_json::to_vec(&json).ok().map(Bytes::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openais_answers_for_foreign_reasoning_are_known() {
        for body in [
            r#"{"error":{"message":"The encrypted content gAAA...2A== could not be verified. Reason: Encrypted content organization_id did not match the target organization.","type":"invalid_request_error","param":null,"code":"invalid_encrypted_content"}}"#,
            r#"{"error":{"message":"The encrypted content gAAA...dQ== could not be verified.","type":"invalid_request_error","param":null,"code":null}}"#,
        ] {
            assert!(refused_answer(body.as_bytes()), "{body}");
        }
        for body in [
            r#"{"error":{"message":"Invalid value for 'input'.","type":"invalid_request_error","code":"invalid_value"}}"#,
            r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}"#,
            "not json",
        ] {
            assert!(!refused_answer(body.as_bytes()), "{body}");
        }
    }

    #[test]
    fn encrypted_reasoning_and_tool_call_ids_are_removed_and_nothing_else() {
        let body = r#"{"model":"m","stream":true,"input":[
            {"role":"user","content":"hi"},
            {"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"gAAA-dummy"},
            {"type":"function_call","id":"fc_1","call_id":"call_1","name":"ls","arguments":"{}"},
            {"type":"function_call_output","call_id":"call_1","output":"a b"},
            {"type":"message","role":"assistant","id":"msg_1","content":[{"type":"output_text","text":"done"}]}
        ]}"#;
        let out: Value = serde_json::from_slice(&without(body.as_bytes()).unwrap()).unwrap();
        let input = out["input"].as_array().unwrap();
        assert_eq!(input.len(), 4);
        assert!(input.iter().all(|i| i["type"] != "reasoning"));
        assert!(input[1].get("id").is_none(), "{}", input[1]);
        assert_eq!(input[1]["call_id"], "call_1");
        assert_eq!(input[3]["id"], "msg_1", "a message keeps its id");
        assert_eq!(
            (out["model"].as_str(), out["stream"].as_bool()),
            (Some("m"), Some(true))
        );
    }

    #[test]
    fn a_call_with_no_encrypted_reasoning_is_not_sent_again() {
        for body in [
            r#"{"input":[{"role":"user","content":"hi"}]}"#,
            r#"{"input":[{"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":null}]}"#,
            r#"{"input":"hi"}"#,
            "not json",
        ] {
            assert!(without(body.as_bytes()).is_none(), "{body}");
        }
    }
}
