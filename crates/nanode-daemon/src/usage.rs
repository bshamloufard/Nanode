//! What model calls used, as the harness counts it (events.md, Usage). Pi
//! reports it on each assistant message, for the main agent and for a
//! subagent alike; Claude Code's translator writes it the same way.

use nanode_proto::HarnessUsage;
use serde_json::Value;

/// What an assistant message (`message_end`) used, itself counted when it
/// was a model call.
pub fn of_message(message: &Value) -> HarnessUsage {
    let usage = &message["usage"];
    let mut used = HarnessUsage {
        input_tokens: usage["input"].as_u64().unwrap_or(0),
        output_tokens: usage["output"].as_u64().unwrap_or(0),
        cache_read_tokens: usage["cacheRead"].as_u64().unwrap_or(0),
        cache_write_tokens: usage["cacheWrite"].as_u64().unwrap_or(0),
        model_calls: 0,
    };
    used.model_calls = u64::from(is_model_call(message, &used));
    used
}

/// Adds `used` to `total`.
pub fn add(total: &mut HarnessUsage, used: &HarnessUsage) {
    total.input_tokens += used.input_tokens;
    total.output_tokens += used.output_tokens;
    total.cache_read_tokens += used.cache_read_tokens;
    total.cache_write_tokens += used.cache_write_tokens;
    total.model_calls += used.model_calls;
}

/// Pi also ends a run that failed or was aborted outside a model call (an
/// abort while a tool runs) with an assistant message of its own: stop
/// reason `aborted` and no usage, which no call made.
fn is_model_call(message: &Value, used: &HarnessUsage) -> bool {
    let empty = used.input_tokens == 0
        && used.output_tokens == 0
        && used.cache_read_tokens == 0
        && used.cache_write_tokens == 0;
    !(empty && message["stopReason"].as_str() == Some("aborted"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_abort_pi_records_itself_is_not_a_model_call() {
        let none = HarnessUsage::default();
        let some = HarnessUsage {
            input_tokens: 12,
            ..HarnessUsage::default()
        };
        // Pi's own message for a run aborted while a tool ran.
        assert!(!is_model_call(&json!({"stopReason": "aborted"}), &none));
        // A call aborted while it streamed, a failed call, a normal one.
        assert!(is_model_call(&json!({"stopReason": "aborted"}), &some));
        assert!(is_model_call(&json!({"stopReason": "error"}), &none));
        assert!(is_model_call(&json!({"stopReason": "stop"}), &some));
    }
}
