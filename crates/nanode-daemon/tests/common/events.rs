//! What the daemon sent, read back: events each once, and text put together
//! from its deltas.

use nanode_proto::daemon::{DaemonDelta, DaemonEvent};
use serde_json::Value;

/// The item an `item.` event is about.
pub fn item(e: &DaemonEvent) -> &Value {
    &e.data["item"]
}

/// Events by `n`, each once (the last copy received), in `n` order. Only
/// right within one `boot_id`.
pub fn unique(events: Vec<DaemonEvent>) -> Vec<DaemonEvent> {
    let mut by_n = std::collections::BTreeMap::new();
    for e in events {
        by_n.insert(e.n, e);
    }
    by_n.into_values().collect()
}

/// The text items' streamed text, rebuilt from deltas by offset.
pub fn rebuild(deltas: &[DaemonDelta], item_id: &str) -> String {
    let mut text: Vec<char> = Vec::new();
    for d in deltas.iter().filter(|d| d.item_id == item_id) {
        let offset = usize::try_from(d.offset).expect("offset");
        let chars: Vec<char> = d.text.chars().collect();
        assert!(
            offset <= text.len(),
            "a delta leaves a gap: offset {offset} after {}",
            text.len()
        );
        text.truncate(offset);
        text.extend(chars);
    }
    text.into_iter().collect()
}
