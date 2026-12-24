//! Reading a thread's stored events: picking them by type, and what the
//! items they complete say.

use serde_json::Value;

use crate::system::StoredEvent;

/// The one event of `event_type`; panics unless there is exactly one.
pub fn only<'a>(events: &'a [StoredEvent], event_type: &str) -> &'a StoredEvent {
    let found = all_of(events, event_type);
    assert_eq!(found.len(), 1, "one {event_type}: {found:#?}");
    found[0]
}

/// The events of `event_type`.
pub fn all_of<'a>(events: &'a [StoredEvent], event_type: &str) -> Vec<&'a StoredEvent> {
    events.iter().filter(|e| e.event_type == event_type).collect()
}

/// The `seq` of the last event, 0 when there is none.
pub fn last_seq(events: &[StoredEvent]) -> i64 {
    events.last().map_or(0, |e| e.seq)
}

/// The completed items, as `item.completed` carries them.
pub fn completed_items(events: &[StoredEvent]) -> Vec<Value> {
    all_of(events, "item.completed")
        .into_iter()
        .map(|e| e.data["item"].clone())
        .collect()
}

/// The completed tool calls of `tool`.
pub fn tool_items(events: &[StoredEvent], tool: &str) -> Vec<Value> {
    let mut items = completed_items(events);
    items.retain(|i| i["kind"] == "tool_call" && i["tool"] == tool);
    items
}

/// Every completed tool call, as `<tool> <status>: <output>`.
pub fn tool_outputs(events: &[StoredEvent]) -> Vec<String> {
    completed_items(events)
        .iter()
        .filter(|i| i["kind"] == "tool_call")
        .map(|i| {
            format!(
                "{} {}: {}",
                i["tool"].as_str().unwrap_or(""),
                i["status"].as_str().unwrap_or(""),
                output_of(i)
            )
        })
        .collect()
}

/// An item's output text.
pub fn output_of(item: &Value) -> &str {
    item["output"]["text"].as_str().unwrap_or("")
}

/// The agent's completed messages: `(seq, text)`.
pub fn agent_messages(events: &[StoredEvent]) -> Vec<(i64, String)> {
    all_of(events, "item.completed")
        .into_iter()
        .filter(|e| e.data["item"]["kind"] == "agent_message")
        .map(|e| (e.seq, e.data["item"]["text"].as_str().unwrap_or("").to_owned()))
        .collect()
}

/// The agent's completed messages' texts.
pub fn agent_texts(events: &[StoredEvent]) -> Vec<String> {
    agent_messages(events).into_iter().map(|(_, text)| text).collect()
}
