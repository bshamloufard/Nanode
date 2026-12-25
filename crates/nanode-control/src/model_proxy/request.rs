//! Reading a request body as far as the proxy needs: the model, the fields
//! that could reach another model, the thinking setting and the effort. The
//! body is forwarded byte for byte unless the thinking step of decision
//! 0010, the thread's effort or a ChatGPT plan's rules change it.
//!
//! The same reading serves Anthropic's Messages and OpenAI's Responses: the
//! effort is `output_config.effort` in one and `reasoning.effort` in the
//! other. A call on a ChatGPT plan also drops the fields the plan does not
//! take and sets `store: false` and `stream: true`, which the plan requires
//! (decision 0031).
//!
//! The top level is read once, as a list of keys with their raw JSON
//! values, borrowed from the body: nothing below it is parsed or copied.
//! A key that appears twice is refused (the provider might read the other
//! copy than the proxy checked).

use std::borrow::Cow;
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

/// A body to send.
#[derive(Debug)]
pub(super) struct Outbound {
    /// The bytes to forward: the caller's, or the rewritten ones.
    pub body: Bytes,
    /// Whether the thinking step or the thread's effort changed the body.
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
    /// The thread's effort, set as `{effort_key}.effort` on every call. It
    /// changes only between turns, so it never breaks the prompt cache
    /// inside one. `None` leaves the body's own.
    pub effort: Option<&'a str>,
    /// The object the effort goes in: `output_config` (Anthropic) or
    /// `reasoning` (OpenAI).
    pub effort_key: &'static str,
    /// OpenAI's Responses: refuse what OpenAI bills outside the call's
    /// token usage, which the meter could not see or hold to a budget
    /// (built-in tools, background runs, stored prompts).
    pub responses: bool,
}

/// The tool types a Responses call may declare: the harness's own tools,
/// run in the sandbox. OpenAI's built-in tools (web search, code
/// interpreter, file search, image generation, …) bill per use, outside the
/// usage the meter reads.
const RESPONSES_TOOL_TYPES: &[&str] = &["function", "custom"];

/// Fields a ChatGPT plan's Responses call refuses, dropped from the body
/// (OpenAI's rules for using a plan in another app). `service_tier` would
/// ask for a speed the plan does not sell.
pub(super) const PLAN_DROPPED: &[&str] = &[
    "background",
    "conversation",
    "max_output_tokens",
    "max_tool_calls",
    "metadata",
    "moderation",
    "multi_agent",
    "previous_response_id",
    "prompt",
    "prompt_cache_retention",
    "safety_identifier",
    "service_tier",
    "temperature",
    "top_logprobs",
    "top_p",
    "truncation",
    "user",
];

/// A request body that passed the checks.
pub(super) struct Checked<'a> {
    body: &'a Bytes,
    top: TopLevel<'a>,
    /// What decision 0010's thinking step and the thread's effort change: a
    /// member with its new value, or without one when it is dropped.
    changes: Vec<Change>,
    max_tokens: Option<i64>,
}

/// A member of the body and its new value; `None` drops it.
type Change = (&'static str, Option<String>);

/// Check the body and work out what the thinking step and the thread's
/// effort change in it.
pub(super) fn check<'a>(body: &'a Bytes, rules: &Rules<'_>) -> Result<Checked<'a>, Refused> {
    let top: TopLevel<'a> = serde_json::from_slice(body)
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
        if rules.responses
            && let Some(kind) = tools
                .iter()
                .map(|t| t.kind.as_deref().unwrap_or(""))
                .find(|k| !RESPONSES_TOOL_TYPES.contains(k))
        {
            return Err(Refused::invalid(format!(
                "tool type {kind:?} is not allowed: only function and custom tools are."
            )));
        }
    }
    if rules.responses {
        if top.get("background").is_some_and(|v| v.get().trim() != "false") {
            return Err(Refused::invalid(
                "background is not allowed: a call is answered while it runs.",
            ));
        }
        if top.get("prompt").is_some() {
            return Err(Refused::invalid("prompt (a stored prompt) is not allowed."));
        }
    }

    let max_tokens = top
        .get("max_tokens")
        .or_else(|| top.get("max_output_tokens"))
        .and_then(|v| serde_json::from_str::<i64>(v.get()).ok());
    let mut changes = Vec::new();

    if rules.rewrite_thinking
        && let Some(thinking) = top.get("thinking")
    {
        let kind = serde_json::from_str::<ThinkingHead>(thinking.get())
            .ok()
            .and_then(|t| t.kind);
        match kind.as_deref() {
            // Dropped: on these models thinking cannot be turned off.
            Some("disabled") => changes.push(("thinking", None)),
            // Budgets are gone; adaptive thinking takes their place.
            Some("enabled") => changes.push(("thinking", Some(r#"{"type":"adaptive"}"#.to_owned()))),
            // Anything else is left to the provider.
            _ => {}
        }
    }

    if let Some(effort) = rules.effort {
        let key = rules.effort_key;
        let mut config = match top.get(key) {
            None => serde_json::Map::new(),
            Some(raw) => serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(raw.get())
                .map_err(|_| Refused::invalid(format!("{key} must be an object")))?,
        };
        if config.get("effort").and_then(|v| v.as_str()) != Some(effort) {
            config.insert("effort".to_owned(), serde_json::Value::from(effort));
            // A map of JSON values always serialises.
            changes.push((key, Some(serde_json::Value::Object(config).to_string())));
        }
    }

    Ok(Checked {
        body,
        top,
        changes,
        max_tokens,
    })
}

impl Checked<'_> {
    /// The body as it is sent on an API key.
    pub(super) fn on_key(&self) -> Outbound {
        self.with(&self.changes)
    }

    /// The body as it is sent on a ChatGPT plan, whose rules
    /// ([`PLAN_DROPPED`]) change it further.
    pub(super) fn on_plan(&self) -> Outbound {
        let mut changes = self.changes.clone();
        for key in PLAN_DROPPED {
            if self.top.get(key).is_some() {
                changes.push((key, None));
            }
        }
        for (key, value) in [("store", "false"), ("stream", "true")] {
            if self.top.get(key).map(|v| v.get().trim()) != Some(value) {
                changes.push((key, Some(value.to_owned())));
            }
        }
        self.with(&changes)
    }

    fn with(&self, changes: &[Change]) -> Outbound {
        Outbound {
            body: if changes.is_empty() {
                self.body.clone()
            } else {
                self.top.write_with(changes)
            },
            rewritten: !changes.is_empty(),
            max_tokens: self.max_tokens,
        }
    }
}

#[derive(Deserialize)]
struct ToolHead {
    #[serde(default)]
    model: Option<IgnoredAny>,
    #[serde(rename = "type", default)]
    kind: Option<String>,
}

#[derive(Deserialize)]
struct ThinkingHead {
    #[serde(rename = "type", default)]
    kind: Option<String>,
}

/// The top-level object: keys in order with their raw values.
struct TopLevel<'a>(Vec<(Cow<'a, str>, &'a RawValue)>);

/// A key, borrowed unless it holds an escape.
#[derive(Deserialize)]
struct Key<'a>(#[serde(borrow)] Cow<'a, str>);

impl TopLevel<'_> {
    fn get(&self, key: &str) -> Option<&RawValue> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| *v)
    }

    /// The object again, every member as it was except the changed ones: a
    /// change with a value replaces the member in place (or is added at the
    /// end), one without drops it.
    fn write_with(&self, changes: &[Change]) -> Bytes {
        let mut out = Vec::with_capacity(
            self.0
                .iter()
                .map(|(k, v)| k.len() + v.get().len() + 4)
                .sum::<usize>()
                + changes
                    .iter()
                    .map(|(k, v)| k.len() + v.as_ref().map_or(0, String::len) + 4)
                    .sum::<usize>(),
        );
        let mut first = true;
        let mut member = |out: &mut Vec<u8>, key: &str, value: &str| {
            if !first {
                out.push(b',');
            }
            first = false;
            // A string always serialises.
            out.extend_from_slice(serde_json::to_string(key).unwrap_or_default().as_bytes());
            out.push(b':');
            out.extend_from_slice(value.as_bytes());
        };
        out.push(b'{');
        for (key, value) in &self.0 {
            match changes.iter().find(|(k, _)| k == key) {
                Some((_, None)) => {}
                Some((_, Some(new))) => member(&mut out, key, new),
                None => member(&mut out, key, value.get()),
            }
        }
        for (key, value) in changes {
            if let Some(value) = value
                && self.get(key).is_none()
            {
                member(&mut out, key, value);
            }
        }
        out.push(b'}');
        Bytes::from(out)
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for TopLevel<'a> {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = TopLevel<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<TopLevel<'de>, A::Error> {
                let mut seen = HashSet::new();
                let mut entries = Vec::new();
                while let Some(Key(key)) = map.next_key::<Key<'de>>()? {
                    if !seen.insert(key.clone()) {
                        return Err(de::Error::custom(format_args!("duplicate key {key:?}")));
                    }
                    entries.push((key, map.next_value()?));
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

    fn run(body: &str, rewrite: bool) -> Result<Outbound, Refused> {
        run_at(body, rewrite, None)
    }

    fn run_at(body: &str, rewrite: bool, effort: Option<&str>) -> Result<Outbound, Refused> {
        let (allowed, rewrite) = rules(rewrite);
        check(
            &Bytes::from(body.to_owned()),
            &Rules {
                thread_model: MODEL,
                allowed_models: &allowed,
                rewrite_thinking: rewrite,
                effort,
                effort_key: "output_config",
                responses: false,
            },
        )
        .map(|checked| checked.on_key())
    }

    #[test]
    fn a_plan_call_drops_what_the_plan_refuses() {
        let allowed = vec!["gpt-6.2-sol".to_owned()];
        let out = check(
            &Bytes::from_static(
                br#"{"model":"gpt-6.2-sol","input":[],"temperature":0.2,"max_output_tokens":9,"store":true,"previous_response_id":"r","reasoning":{"effort":"low","summary":"auto"},"service_tier":"priority"}"#,
            ),
            &Rules {
                thread_model: "gpt-6.2-sol",
                allowed_models: &allowed,
                rewrite_thinking: false,
                effort: Some("high"),
                effort_key: "reasoning",
                responses: true,
            },
        )
        .unwrap()
        .on_plan();
        assert!(out.rewritten);
        assert_eq!(out.max_tokens, Some(9));
        let v: serde_json::Value = serde_json::from_slice(&out.body).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"model":"gpt-6.2-sol","input":[],"store":false,
                "reasoning":{"effort":"high","summary":"auto"},"stream":true})
        );
        // Already plan-shaped: the same bytes.
        let body = r#"{"model":"gpt-6.2-sol","store":false,"stream":true}"#;
        let out = check(
            &Bytes::from(body),
            &Rules {
                thread_model: "gpt-6.2-sol",
                allowed_models: &allowed,
                rewrite_thinking: false,
                effort: None,
                effort_key: "reasoning",
                responses: true,
            },
        )
        .unwrap()
        .on_plan();
        assert_eq!(out.body, body.as_bytes());
    }

    #[test]
    fn a_responses_call_uses_only_what_the_meter_sees() {
        let allowed = vec!["gpt-6.2-sol".to_owned()];
        let run = |body: &'static str| {
            check(
                &Bytes::from_static(body.as_bytes()),
                &Rules {
                    thread_model: "gpt-6.2-sol",
                    allowed_models: &allowed,
                    rewrite_thinking: false,
                    effort: None,
                    effort_key: "reasoning",
                    responses: true,
                },
            )
            .map(|checked| checked.on_key())
        };
        assert!(run(r#"{"model":"gpt-6.2-sol","tools":[{"type":"function","name":"bash"},{"type":"custom","name":"x"}]}"#).is_ok());
        assert!(run(r#"{"model":"gpt-6.2-sol","background":false}"#).is_ok());
        for bad in [
            r#"{"model":"gpt-6.2-sol","tools":[{"type":"function","name":"bash"},{"type":"web_search"}]}"#,
            r#"{"model":"gpt-6.2-sol","tools":[{"type":"code_interpreter","container":{"type":"auto"}}]}"#,
            r#"{"model":"gpt-6.2-sol","tools":[{"name":"untyped"}]}"#,
            r#"{"model":"gpt-6.2-sol","background":true}"#,
            r#"{"model":"gpt-6.2-sol","prompt":{"id":"pmpt_1"}}"#,
        ] {
            assert_eq!(
                run(bad).unwrap_err().code,
                nanode_proto::codes::INVALID_REQUEST,
                "{bad}"
            );
        }
    }

    #[test]
    fn the_threads_effort_is_set_on_every_call() {
        // Added at the end when the body has no output_config.
        let out = run_at(
            r#"{"model":"claude-opus-5-5","max_tokens":10}"#,
            false,
            Some("high"),
        )
        .unwrap();
        assert!(out.rewritten);
        assert_eq!(
            out.body,
            r#"{"model":"claude-opus-5-5","max_tokens":10,"output_config":{"effort":"high"}}"#.as_bytes()
        );

        // Replaced in place, keeping the rest of output_config.
        let out = run_at(
            r#"{"model":"claude-opus-5-5","output_config":{"effort":"low","format":{"type":"json_schema"}},"stream":true}"#,
            false,
            Some("xhigh"),
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.body).unwrap();
        assert_eq!(v["output_config"]["effort"], "xhigh");
        assert_eq!(v["output_config"]["format"]["type"], "json_schema");
        assert!(String::from_utf8_lossy(&out.body).ends_with(r#","stream":true}"#));

        // Already the thread's effort: the same bytes.
        let body = r#"{"model":"claude-opus-5-5","output_config":{"effort":"max"}}"#;
        let out = run_at(body, false, Some("max")).unwrap();
        assert!(!out.rewritten);
        assert_eq!(out.body, body.as_bytes());

        // With the thinking step in the same call.
        let out = run_at(
            r#"{"model":"claude-opus-5-5","thinking":{"type":"disabled"}}"#,
            true,
            Some("low"),
        )
        .unwrap();
        assert_eq!(
            out.body,
            r#"{"model":"claude-opus-5-5","output_config":{"effort":"low"}}"#.as_bytes()
        );

        // An output_config that is not an object is refused.
        assert!(
            run_at(
                r#"{"model":"claude-opus-5-5","output_config":"high"}"#,
                false,
                Some("high")
            )
            .is_err()
        );
        // No thread effort: output_config is the caller's.
        let body = r#"{"model":"claude-opus-5-5","output_config":"anything"}"#;
        assert_eq!(run(body, false).unwrap().body, body.as_bytes());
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
