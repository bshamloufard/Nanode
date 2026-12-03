//! Reading a Messages request body as far as the proxy needs: the model, the
//! fields that could reach another model, and the thinking setting. The
//! body is forwarded byte for byte unless the thinking step of decision 0010
//! changes it.
//!
//! The top level is read as a list of keys with their raw JSON values, so
//! nothing below it is parsed or copied, and a key that appears twice is
//! refused (the provider might read the other copy than the proxy checked).

use std::collections::HashSet;
use std::fmt;

use bytes::Bytes;
use serde::Deserialize;
use serde::de::{self, IgnoredAny, MapAccess, Visitor};
use serde_json::value::RawValue;

/// Why a body was refused. Each answers 400; the message is safe to return
/// to the caller and is never logged with the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Refused {
    /// Nanode's code: `invalid_request` or `unknown_model`.
    pub code: &'static str,
    /// For people.
    pub message: String,
}

impl Refused {
    fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: nanode_proto::codes::INVALID_REQUEST,
            message: message.into(),
        }
    }
}

/// A body that passed the checks.
#[derive(Debug)]
pub(super) struct Checked {
    /// The bytes to forward: the caller's, or the rewritten ones.
    pub body: Bytes,
    /// Whether the thinking step changed the body.
    pub rewritten: bool,
    /// The body's `max_tokens`, when it is a whole number. It bounds what a
    /// call cut short is charged for its output.
    pub max_tokens: Option<i64>,
}

/// What the proxy allows for this call.
pub(super) struct Rules<'a> {
    /// The thread's model.
    pub thread_model: &'a str,
    /// `ANTHROPIC_ALLOWED_MODELS`.
    pub allowed_models: &'a [String],
    /// Apply decision 0010's thinking step.
    pub rewrite_thinking: bool,
}

/// Check the body and apply the thinking step.
pub(super) fn check(body: Bytes, rules: &Rules<'_>) -> Result<Checked, Refused> {
    let top: TopLevel = serde_json::from_slice(&body)
        .map_err(|e| Refused::invalid(format!("the body is not a JSON object: {e}")))?;

    let model_raw = top
        .get("model")
        .ok_or_else(|| Refused::invalid("model is required"))?;
    let model: String =
        serde_json::from_str(model_raw.get()).map_err(|_| Refused::invalid("model must be a string"))?;
    if !rules.allowed_models.contains(&model) {
        return Err(Refused {
            code: nanode_proto::codes::UNKNOWN_MODEL,
            message: format!("{model} is not an allowed model."),
        });
    }
    if model != rules.thread_model {
        return Err(Refused::invalid(format!(
            "model must be this thread's model, {}.",
            rules.thread_model
        )));
    }

    // Ways a request can make the provider run a model other than `model`.
    if top.get("fallbacks").is_some() {
        return Err(Refused::invalid(
            "fallbacks is not allowed: a thread calls only its own model.",
        ));
    }
    if let Some(tools) = top.get("tools") {
        let tools: Vec<ToolHead> = serde_json::from_str(tools.get())
            .map_err(|_| Refused::invalid("tools must be an array of objects"))?;
        if tools.iter().any(|t| t.model.is_some()) {
            return Err(Refused::invalid(
                "a tool that names a model is not allowed: a thread calls only its own model.",
            ));
        }
    }

    let max_tokens = top
        .get("max_tokens")
        .and_then(|v| serde_json::from_str::<i64>(v.get()).ok());
    let unchanged = |body| {
        Ok(Checked {
            body,
            rewritten: false,
            max_tokens,
        })
    };
    if !rules.rewrite_thinking {
        return unchanged(body);
    }
    let Some(thinking) = top.get("thinking") else {
        return unchanged(body);
    };
    let kind = serde_json::from_str::<ThinkingHead>(thinking.get())
        .ok()
        .and_then(|t| t.kind);
    let replacement = match kind.as_deref() {
        // Dropped: on these models thinking cannot be turned off.
        Some("disabled") => Replacement::Drop,
        // Budgets are gone; adaptive thinking takes their place.
        Some("enabled") => Replacement::Adaptive,
        _ => return unchanged(body),
    };
    Ok(Checked {
        body: top.write_with_thinking(replacement),
        rewritten: true,
        max_tokens,
    })
}

enum Replacement {
    Drop,
    Adaptive,
}

#[derive(Deserialize)]
struct ToolHead {
    #[serde(default)]
    model: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct ThinkingHead {
    #[serde(rename = "type", default)]
    kind: Option<String>,
}

/// The top-level object: keys in order with their raw values.
struct TopLevel(Vec<(String, Box<RawValue>)>);

impl TopLevel {
    fn get(&self, key: &str) -> Option<&RawValue> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| &**v)
    }

    /// The object again, every member as it was except `thinking`.
    fn write_with_thinking(&self, replacement: Replacement) -> Bytes {
        let mut out = Vec::with_capacity(self.0.iter().map(|(k, v)| k.len() + v.get().len() + 4).sum());
        out.push(b'{');
        let mut first = true;
        for (key, value) in &self.0 {
            let value = if key == "thinking" {
                match replacement {
                    Replacement::Drop => continue,
                    Replacement::Adaptive => r#"{"type":"adaptive"}"#,
                }
            } else {
                value.get()
            };
            if !first {
                out.push(b',');
            }
            first = false;
            // A string always serialises.
            out.extend_from_slice(serde_json::to_string(key).unwrap_or_default().as_bytes());
            out.push(b':');
            out.extend_from_slice(value.as_bytes());
        }
        out.push(b'}');
        Bytes::from(out)
    }
}

impl<'de> Deserialize<'de> for TopLevel {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = TopLevel;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<TopLevel, A::Error> {
                let mut seen = HashSet::new();
                let mut entries = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !seen.insert(key.clone()) {
                        return Err(de::Error::custom(format_args!("duplicate key {key:?}")));
                    }
                    let value: Box<RawValue> = map.next_value()?;
                    entries.push((key, value));
                }
                Ok(TopLevel(entries))
            }
        }
        deserializer.deserialize_map(V)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODEL: &str = "claude-opus-5-5";

    fn rules(rewrite: bool) -> (Vec<String>, bool) {
        (vec![MODEL.to_owned(), "claude-sonnet-5-5".to_owned()], rewrite)
    }

    fn run(body: &str, rewrite: bool) -> Result<Checked, Refused> {
        let (allowed, rewrite) = rules(rewrite);
        check(
            Bytes::from(body.to_owned()),
            &Rules {
                thread_model: MODEL,
                allowed_models: &allowed,
                rewrite_thinking: rewrite,
            },
        )
    }

    #[test]
    fn untouched_bodies_are_the_same_bytes() {
        let bodies = [
            r#"{"model":"claude-opus-5-5","max_tokens":10,"messages":[]}"#,
            // Odd spacing, unicode escapes and number forms survive.
            "{ \"model\" : \"claude-opus-5-5\",\n \"x\": 1.50e3, \"s\": \"\\u00e9\", \"stream\": true }",
            r#"{"model":"claude-opus-5-5","thinking":{"type":"adaptive","display":"summarized"}}"#,
            r#"{"model":"claude-opus-5-5","tools":[{"name":"bash","input_schema":{"properties":{"model":{}}}}]}"#,
        ];
        for body in bodies {
            for rewrite in [false, true] {
                let out = run(body, rewrite).unwrap();
                assert_eq!(out.body, body.as_bytes(), "{body}");
                assert!(!out.rewritten);
            }
        }
    }

    #[test]
    fn thinking_step_does_exactly_what_decision_0010_says() {
        let disabled = r#"{"model":"claude-opus-5-5", "thinking": {"type":"disabled"}, "messages":[{"role":"user","content":"hi"}],"max_tokens":32000}"#;
        let out = run(disabled, true).unwrap();
        assert!(out.rewritten);
        assert_eq!(
            out.body,
            r#"{"model":"claude-opus-5-5","messages":[{"role":"user","content":"hi"}],"max_tokens":32000}"#
                .as_bytes()
        );

        let enabled = r#"{"model":"claude-opus-5-5","thinking":{"type":"enabled","budget_tokens":16384,"display":"summarized"},"stream":true}"#;
        let out = run(enabled, true).unwrap();
        assert!(out.rewritten);
        assert_eq!(
            out.body,
            r#"{"model":"claude-opus-5-5","thinking":{"type":"adaptive"},"stream":true}"#.as_bytes()
        );

        // Unflagged model: the same bodies pass unchanged.
        for body in [disabled, enabled] {
            let out = run(body, false).unwrap();
            assert!(!out.rewritten);
            assert_eq!(out.body, body.as_bytes());
        }
        // A thinking value the step does not know is left to the provider.
        for body in [
            r#"{"model":"claude-opus-5-5","thinking":"disabled"}"#,
            r#"{"model":"claude-opus-5-5","thinking":{"type":"between_tools"}}"#,
            r#"{"model":"claude-opus-5-5","thinking":null}"#,
        ] {
            let out = run(body, true).unwrap();
            assert_eq!(out.body, body.as_bytes());
        }
    }

    #[test]
    fn max_tokens_is_read_when_whole() {
        let out = run(r#"{"model":"claude-opus-5-5","max_tokens":32000}"#, false).unwrap();
        assert_eq!(out.max_tokens, Some(32000));
        let out = run(
            r#"{"model":"claude-opus-5-5","max_tokens":10,"thinking":{"type":"disabled"}}"#,
            true,
        )
        .unwrap();
        assert_eq!(out.max_tokens, Some(10));
        for body in [
            r#"{"model":"claude-opus-5-5"}"#,
            r#"{"model":"claude-opus-5-5","max_tokens":"9"}"#,
            r#"{"model":"claude-opus-5-5","max_tokens":1.5}"#,
        ] {
            assert_eq!(run(body, false).unwrap().max_tokens, None, "{body}");
        }
    }

    #[test]
    fn model_rules() {
        assert_eq!(
            run(r#"{"model":"claude-x"}"#, false).unwrap_err().code,
            "unknown_model"
        );
        // Allowed, but not this thread's model.
        assert_eq!(
            run(r#"{"model":"claude-sonnet-5-5"}"#, false).unwrap_err().code,
            "invalid_request"
        );
        for bad in [
            r#"{"max_tokens":1}"#,
            r#"{"model":5}"#,
            "[]",
            "not json",
            "",
            // The provider might read either copy.
            r#"{"model":"claude-opus-5-5","model":"claude-x"}"#,
            r#"{"model":"claude-opus-5-5","mod\u0065l":"claude-x"}"#,
            r#"{"model":"claude-opus-5-5","fallbacks":"default"}"#,
            r#"{"model":"claude-opus-5-5","tools":[{"type":"advisor","model":"claude-x"}]}"#,
            r#"{"model":"claude-opus-5-5","tools":{"a":1}}"#,
            r#"{"model":"claude-opus-5-5"} trailing"#,
        ] {
            assert!(run(bad, false).is_err(), "{bad}");
        }
    }
}
