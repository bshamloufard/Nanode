//! The page as text: an outline of its accessibility tree
//! (`Accessibility.getFullAXTree`), one element per line, indented by depth,
//! in which every element the agent can act on carries a reference such as
//! `[ref=e12]`.
//!
//! Everything taken from the page (names, values, URLs) is written as a
//! JSON string, so a page cannot forge a line or a reference with text of
//! its own.

use std::collections::HashMap;
use std::fmt::Write as _;

use serde_json::Value;

/// Roles the agent can act on.
const ACTIONABLE: &[&str] = &[
    "button",
    "link",
    "textbox",
    "searchbox",
    "combobox",
    "checkbox",
    "radio",
    "switch",
    "slider",
    "spinbutton",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "tab",
    "option",
    "treeitem",
    "listbox",
    "ListBoxOption",
    "MenuListOption",
    "MenuListPopup",
    "PopUpButton",
    "ToggleButton",
];

/// Roles left out with everything below them.
const DROPPED: &[&str] = &["InlineTextBox", "LineBreak", "ListMarker"];

/// Roles that only group: not written, their children are.
const TRANSPARENT: &[&str] = &["generic", "none", "presentation", "GenericContainer", "Ignored"];

/// Boolean and level properties worth a word in the outline.
const STATES: &[&str] = &[
    "checked", "pressed", "selected", "expanded", "disabled", "required", "readonly", "focused",
];

/// The longest name or value written; longer ones are cut with `…`.
const MAX_TEXT: usize = 160;

/// An element the agent can act on, by its reference number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub number: u64,
    /// `backendDOMNodeId`, which `DOM.*` calls take.
    pub backend_node: i64,
    /// Its role and name, for the tools' answers.
    pub label: String,
}

/// An outline and the references in it.
#[derive(Debug)]
pub struct Outline {
    pub text: String,
    pub targets: Vec<Target>,
    /// Lines left out because the outline reached its cap.
    pub cut_lines: usize,
}

struct Line {
    depth: usize,
    text: String,
    target: Option<Target>,
}

/// Builds the outline of `nodes`, numbering references from `first`, and
/// cuts it at a line boundary before `max_bytes`.
pub fn outline(nodes: &[Value], first: u64, max_bytes: usize) -> Outline {
    let by_id: HashMap<&str, &Value> = nodes
        .iter()
        .filter_map(|n| Some((n.get("nodeId")?.as_str()?, n)))
        .collect();
    let root = nodes
        .iter()
        .find(|n| n.get("parentId").is_none())
        .or_else(|| nodes.first());
    let mut lines = Vec::new();
    let mut next = first;
    if let Some(root) = root {
        walk(root, &by_id, 0, "", &mut next, &mut lines, 0);
    }
    let mut text = String::new();
    let mut targets = Vec::new();
    let mut cut_lines = 0;
    for (i, line) in lines.iter().enumerate() {
        let rendered = format!("{}- {}\n", "  ".repeat(line.depth), line.text);
        if text.len() + rendered.len() > max_bytes {
            cut_lines = lines.len() - i;
            break;
        }
        text.push_str(&rendered);
        if let Some(target) = &line.target {
            targets.push(target.clone());
        }
    }
    Outline {
        text,
        targets,
        cut_lines,
    }
}

fn walk(
    node: &Value,
    by_id: &HashMap<&str, &Value>,
    depth: usize,
    parent_name: &str,
    next: &mut u64,
    lines: &mut Vec<Line>,
    level: usize,
) {
    // A cycle or an absurdly deep page stops here.
    if level > 256 {
        return;
    }
    let role = text_of(node.get("role"));
    if DROPPED.contains(&role.as_str()) {
        return;
    }
    let ignored = node.get("ignored").and_then(Value::as_bool).unwrap_or(false);
    let name = text_of(node.get("name"));
    let backend = node.get("backendDOMNodeId").and_then(Value::as_i64);
    let actionable = !ignored
        && backend.is_some()
        && !property_true(node, "disabled")
        && (ACTIONABLE.contains(&role.as_str())
            || property_true(node, "focusable") && !matches!(role.as_str(), "RootWebArea" | "WebArea"));
    let shown = !ignored
        && (actionable
            || !TRANSPARENT.contains(&role.as_str())
                && !(role == "StaticText" && (name.trim().is_empty() || name == parent_name)));
    let (child_depth, child_parent_name) = if shown {
        let mut text = role.clone();
        if !name.is_empty() {
            let _ = write!(text, " {}", quoted(&name));
        }
        for (key, value) in attributes(node, &role) {
            let _ = write!(text, " [{key}{value}]");
        }
        let target = if actionable {
            let number = *next;
            *next += 1;
            let _ = write!(text, " [ref=e{number}]");
            Some(Target {
                number,
                backend_node: backend.unwrap_or_default(),
                label: if name.is_empty() {
                    role.clone()
                } else {
                    format!("{role} {}", quoted(&name))
                },
            })
        } else {
            None
        };
        let value = text_of(node.get("value"));
        if !value.is_empty() && value != name {
            let _ = write!(text, ": {}", quoted(&value));
        }
        lines.push(Line { depth, text, target });
        (depth + 1, name)
    } else {
        (depth, parent_name.to_owned())
    };
    for id in node
        .get("childIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if let Some(child) = by_id.get(id) {
            walk(
                child,
                by_id,
                child_depth,
                &child_parent_name,
                next,
                lines,
                level + 1,
            );
        }
    }
}

/// `[level=2]`, `[checked]`, `[url="…"]` and the like.
fn attributes(node: &Value, role: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for property in node
        .get("properties")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = property.get("name").and_then(Value::as_str).unwrap_or("");
        let value = property.get("value").and_then(|v| v.get("value"));
        match (name, value) {
            ("level", Some(Value::Number(n))) => out.push(("level".into(), format!("={n}"))),
            ("url", Some(Value::String(url))) if role == "link" => {
                out.push(("url".into(), format!("={}", quoted(url))));
            }
            (state, Some(Value::Bool(true))) if STATES.contains(&state) => {
                out.push((state.into(), String::new()))
            }
            ("checked" | "pressed", Some(Value::String(mixed))) if mixed == "mixed" => {
                out.push((name.into(), "=mixed".into()));
            }
            _ => {}
        }
    }
    out
}

fn property_true(node: &Value, wanted: &str) -> bool {
    node.get("properties")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|p| {
            p.get("name").and_then(Value::as_str) == Some(wanted)
                && p.get("value").and_then(|v| v.get("value")) == Some(&Value::Bool(true))
        })
}

/// The `value` of an `AXValue`, as text.
fn text_of(value: Option<&Value>) -> String {
    match value.and_then(|v| v.get("value")) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// Page text as a JSON string, cut to [`MAX_TEXT`] characters.
pub fn quoted(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = if text.chars().count() > MAX_TEXT {
        text.chars().take(MAX_TEXT).chain(['…']).collect()
    } else {
        text
    };
    serde_json::to_string(&cut).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(
        id: &str,
        parent: Option<&str>,
        role: &str,
        name: &str,
        children: &[&str],
        backend: i64,
    ) -> Value {
        let mut n = json!({
            "nodeId": id,
            "ignored": false,
            "role": {"type": "role", "value": role},
            "name": {"type": "computedString", "value": name},
            "childIds": children,
            "backendDOMNodeId": backend,
        });
        if let Some(p) = parent {
            n["parentId"] = json!(p);
        }
        n
    }

    fn page() -> Vec<Value> {
        let mut field = node("4", Some("2"), "textbox", "Name", &[], 14);
        field["value"] = json!({"type": "string", "value": "Ada"});
        field["properties"] =
            json!([{"name": "focusable", "value": {"type": "booleanOrUndefined", "value": true}}]);
        let mut heading = node("3", Some("2"), "heading", "Hello", &["7"], 13);
        heading["properties"] = json!([{"name": "level", "value": {"type": "integer", "value": 1}}]);
        vec![
            node("1", None, "RootWebArea", "Test page", &["2"], 1),
            node("2", Some("1"), "generic", "", &["3", "4", "5", "6"], 12),
            heading,
            field,
            node("5", Some("2"), "button", "Save", &["8"], 15),
            node(
                "6",
                Some("2"),
                "StaticText",
                "Say \"hi\"\n- button [ref=e1]",
                &[],
                16,
            ),
            node("7", Some("3"), "StaticText", "Hello", &[], 17),
            node("8", Some("5"), "StaticText", "Save", &[], 18),
        ]
    }

    #[test]
    fn actionable_elements_get_references_and_page_text_is_quoted() {
        let out = outline(&page(), 5, 10_000);
        assert_eq!(
            out.text,
            "- RootWebArea \"Test page\"\n\
             \x20 - heading \"Hello\" [level=1]\n\
             \x20 - textbox \"Name\" [ref=e5]: \"Ada\"\n\
             \x20 - button \"Save\" [ref=e6]\n\
             \x20 - StaticText \"Say \\\"hi\\\" - button [ref=e1]\"\n"
        );
        assert_eq!(
            out.targets,
            vec![
                Target {
                    number: 5,
                    backend_node: 14,
                    label: "textbox \"Name\"".into()
                },
                Target {
                    number: 6,
                    backend_node: 15,
                    label: "button \"Save\"".into()
                },
            ]
        );
        assert_eq!(out.cut_lines, 0);
    }

    #[test]
    fn an_outline_over_the_cap_is_cut_and_keeps_only_the_references_shown() {
        let out = outline(&page(), 1, 80);
        assert_eq!(out.cut_lines, 3);
        assert_eq!(out.targets.len(), 0);
        assert!(out.text.len() <= 80);
    }

    #[test]
    fn long_text_is_cut() {
        let long = "x".repeat(500);
        let q = quoted(&long);
        assert_eq!(q.chars().count(), MAX_TEXT + 3);
        assert!(q.ends_with("…\""));
    }
}
