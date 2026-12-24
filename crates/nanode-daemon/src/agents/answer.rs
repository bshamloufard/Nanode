//! What a child came to, read from its records and never from its exit code
//! (Pi exits 0 when its model call failed).

use std::time::Duration;

use nanode_proto::HarnessUsage;
use serde_json::Value;

use super::{Limits, Why};

/// The most of a failed model call's message quoted.
const ERROR_CHARS: usize = 2000;

/// What was read of a child's records.
#[derive(Debug, Default)]
pub(super) struct Reading {
    /// Its last assistant message.
    pub(super) last: Option<Last>,
    pub(super) usage: HarnessUsage,
    /// `agent_settled` came.
    pub(super) settled: bool,
}

#[derive(Debug)]
pub(super) struct Last {
    text: String,
    stop_reason: String,
    error: Option<String>,
}

/// What a record was, for the core.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Seen {
    /// A tool-call record: an item of the open turn.
    Tool,
    /// An assistant message: what its model call used.
    Usage(HarnessUsage),
    Other,
}

impl Reading {
    /// Takes in one record.
    pub(super) fn record(&mut self, r: &Value) -> Seen {
        match r.get("type").and_then(Value::as_str).unwrap_or("") {
            "message_end" if r.pointer("/message/role").and_then(Value::as_str) == Some("assistant") => {
                let m = &r["message"];
                let usage = &m["usage"];
                let mut used = HarnessUsage {
                    input_tokens: usage["input"].as_u64().unwrap_or(0),
                    output_tokens: usage["output"].as_u64().unwrap_or(0),
                    cache_read_tokens: usage["cacheRead"].as_u64().unwrap_or(0),
                    cache_write_tokens: usage["cacheWrite"].as_u64().unwrap_or(0),
                    model_calls: 0,
                };
                used.model_calls = u64::from(crate::items::is_model_call(m, &used));
                add(&mut self.usage, &used);
                let text = m["content"]
                    .as_array()
                    .map(|parts| {
                        parts
                            .iter()
                            .filter(|p| p["type"] == "text")
                            .filter_map(|p| p["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .or_else(|| m["content"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                self.last = Some(Last {
                    text,
                    stop_reason: m["stopReason"].as_str().unwrap_or("").to_owned(),
                    error: m["errorMessage"].as_str().map(str::to_owned),
                });
                Seen::Usage(used)
            }
            "agent_settled" => {
                self.settled = true;
                Seen::Other
            }
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => Seen::Tool,
            _ => Seen::Other,
        }
    }
}

/// Adds `b` to `a`.
pub(super) fn add(a: &mut HarnessUsage, b: &HarnessUsage) {
    a.input_tokens += b.input_tokens;
    a.output_tokens += b.output_tokens;
    a.cache_read_tokens += b.cache_read_tokens;
    a.cache_write_tokens += b.cache_write_tokens;
    a.model_calls += b.model_calls;
}

/// The main agent's result: the child's final message, cut to the cap, or
/// (failed) why there is none. Never made up.
pub(super) fn answer(
    reading: &Reading,
    why: Option<&Why>,
    exit: Option<&str>,
    limits: &Limits,
) -> (String, bool) {
    let fail = |why: String| {
        (
            format!("The subagent ended without a final message: {why}."),
            true,
        )
    };
    // A child that settled with a final message answered: what ended it
    // afterwards (its time limit while it was exiting) takes nothing away.
    let usable = reading
        .last
        .as_ref()
        .filter(|l| !matches!(l.stop_reason.as_str(), "error" | "aborted") && !l.text.trim().is_empty());
    if reading.settled
        && let Some(last) = usable
    {
        return (final_text(last, limits.result_cap), false);
    }
    match why {
        Some(Why::Timeout) => return fail(format!("timed out after {}", human(limits.timeout))),
        Some(Why::Gone) => return fail("it was stopped because its tool call was aborted".to_owned()),
        Some(Why::TurnEnded) => return fail("it was stopped because the turn ended".to_owned()),
        Some(Why::Stopped(reason)) => return fail(format!("it was stopped: {reason}")),
        None => {}
    }
    if let Some(last) = &reading.last {
        match last.stop_reason.as_str() {
            "error" => {
                let message = last.error.as_deref().unwrap_or("no reason given");
                return fail(format!(
                    "its model call failed: {}",
                    nanode_proto::text::cut_to_chars(message.trim(), ERROR_CHARS)
                ));
            }
            "aborted" => return fail("it was aborted".to_owned()),
            _ => {}
        }
    }
    if !reading.settled {
        return fail(format!(
            "it exited before it finished ({})",
            exit.unwrap_or("it was not seen to exit")
        ));
    }
    match &reading.last {
        None => fail("it gave no answer".to_owned()),
        Some(_) => fail("its last message had no text".to_owned()),
    }
}

/// A usable final message, cut to `max` bytes; one that did not end as a
/// turn normally ends (`length`: the output limit) says it may be
/// incomplete.
fn final_text(last: &Last, max: usize) -> String {
    let text = last.text.trim();
    let note = match last.stop_reason.as_str() {
        "stop" | "" => return cap(text, max, ""),
        "length" => "[Nanode: the subagent's final message was cut off at the output limit and may be \
                     incomplete]"
            .to_owned(),
        other => format!(
            "[Nanode: the subagent's final message ended with stop reason `{}` and may be incomplete]",
            nanode_proto::text::cut_to_chars(other, 40)
        ),
    };
    cap(text, max, &format!("\n\n{note}"))
}

/// `text` and then `tail` within `max` bytes: when it is too long, the
/// start of `text`, a line that says it was cut, and `tail`.
fn cap(text: &str, max: usize, tail: &str) -> String {
    if text.len() + tail.len() <= max {
        return format!("{text}{tail}");
    }
    let note = format!(
        "\n\n[Nanode: the subagent's final message was cut here: it was {} bytes, and at most {} KiB is kept]",
        text.len(),
        max / 1024
    );
    let kept = nanode_proto::text::cut_to_bytes(text, max.saturating_sub(note.len() + tail.len()));
    format!("{kept}{note}{tail}")
}

/// "30 minutes", "1 minute", "45 seconds", "300 ms".
fn human(d: Duration) -> String {
    let s = d.as_secs();
    if d.as_millis() < 1000 {
        format!("{} ms", d.as_millis())
    } else if s < 60 || !s.is_multiple_of(60) {
        format!("{s} seconds")
    } else if s == 60 {
        "1 minute".to_owned()
    } else {
        format!("{} minutes", s / 60)
    }
}
