//! Items: the visible steps of a turn (events.md, Items).

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::tagged::{Payload, TaggedUnion, read_fields, write_unknown};

string_enum! {
    /// The channel a tool acts through.
    pub enum ToolChannel {
        /// A shell command.
        Shell => "shell",
        /// File reads and edits.
        Files => "files",
        /// The browser through DevTools.
        Browser => "browser",
        /// Screenshots, mouse and keyboard.
        Pixels => "pixels",
        /// The accessibility tree.
        Accessibility => "accessibility",
        /// Nanode's own tools.
        Nanode => "nanode",
        /// A subagent the call started (`run_subagent`).
        Agent => "agent",
        /// Anything else.
        Other => "other",
    }
}

string_enum! {
    /// The status of a tool call.
    pub enum ToolStatus {
        /// Still running.
        Running => "running",
        /// Finished without error.
        Ok => "ok",
        /// Finished with an error.
        Error => "error",
    }
}

/// One visible step of a turn (events.md, Items).
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Unique within the thread; at most 64 ASCII characters.
    pub id: String,
    /// One line for the UI. A reader that does not know the kind shows this.
    pub title: String,
    /// `kind` and the fields that go with it.
    pub detail: ItemDetail,
}

impl Item {
    /// The item's `kind`.
    pub fn kind(&self) -> &str {
        self.detail.tag()
    }
}

impl Serialize for Item {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Fields<'a> {
            id: &'a str,
            kind: &'a str,
            title: &'a str,
            #[serde(flatten)]
            detail: Payload<'a, ItemDetail>,
        }
        let (id, title) = (&self.id, &self.title);
        if let ItemDetail::Unknown { tag, payload } = &self.detail {
            return write_unknown(
                &[("id", id), ("kind", tag), ("title", title)],
                payload,
                serializer,
            );
        }
        Fields {
            id,
            kind: self.kind(),
            title,
            detail: Payload(&self.detail),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Item {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ItemVisitor)
    }
}

struct ItemVisitor;

impl<'de> Visitor<'de> for ItemVisitor {
    type Value = Item;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a map")
    }

    fn visit_map<A: MapAccess<'de>>(self, object: A) -> Result<Item, A::Error> {
        let ([id, kind, title], detail) = read_fields(object, ["id", "kind", "title"])?;
        Ok(Item {
            id: id.into_owned(),
            title: title.into_owned(),
            detail: ItemDetail::read(&kind, detail.into_deserializer())?,
        })
    }
}

tagged_union! {
    /// An item's `kind` and its extra fields. An unknown kind keeps its fields.
    pub enum ItemDetail {
        /// Text from the model. Title `Message`.
        "agent_message" => AgentMessage(TextItem),
        /// A summary of the model's thinking. Title `Thinking`.
        "reasoning" => Reasoning(TextItem),
        /// A tool call. Title chosen per tool.
        "tool_call" => ToolCall(ToolCall),
    }
}

/// The fields of an `agent_message` or `reasoning` item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextItem {
    /// The text; empty in `item.started`.
    pub text: String,
}

/// The fields of a `tool_call` item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// The tool's name.
    pub tool: String,
    /// The channel it acts through.
    pub channel: ToolChannel,
    /// Its input, as given to the tool.
    pub input: Value,
    /// `running` in `item.started`.
    pub status: ToolStatus,
    /// Its output; absent in `item.started`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<ToolOutput>,
    /// The command's exit code, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The terminal the command ran in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    /// How long it ran; on completion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// The subagent that made the call: the id of the `run_subagent` item
    /// that owns it. Absent for the main agent's own calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// A tool's output as an event carries it: at most 32 KiB, the first 8 KiB
/// and the last 24 KiB (see [`crate::text::truncate_tool_output`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// The text kept.
    pub text: String,
    /// Whether text was cut.
    pub truncated: bool,
    /// The real size of the whole output, in bytes.
    pub total_bytes: u64,
}

impl ToolOutput {
    /// The event form of a whole output.
    pub fn from_full(full: &str) -> Self {
        let (text, truncated) = crate::text::truncate_tool_output(full);
        Self {
            text,
            truncated,
            total_bytes: full.len() as u64,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn unknown_item_kind_keeps_its_fields() {
        let raw = json!({"id": "it_9", "kind": "plan", "title": "Plan", "steps": ["a", "b"]});
        let item: Item = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(item.kind(), "plan");
        assert_eq!(item.title, "Plan");
        assert_eq!(serde_json::to_value(&item).unwrap(), raw);
    }

    #[test]
    fn tool_output_from_full() {
        let out = ToolOutput::from_full("hi");
        assert_eq!(
            out,
            ToolOutput {
                text: "hi".into(),
                truncated: false,
                total_bytes: 2
            }
        );
        let big = "x".repeat(40_000);
        let out = ToolOutput::from_full(&big);
        assert!(out.truncated);
        assert_eq!(out.total_bytes, 40_000);
        assert_eq!(out.text.len(), 32 * 1024);
    }
}
