//! The fake model's script language: finding the script in a conversation,
//! parsing it strictly, and turning the step for this call into a plan.
//! The language itself is documented on the parent module.

use std::fmt;
use std::time::Duration;

use serde_json::Value;

/// Opens a script; must be alone on its line.
pub const SCRIPT_OPEN: &str = "[[nanode-fake-script";
/// Closes a script; must be alone on its line.
pub const SCRIPT_CLOSE: &str = "]]";
/// What the fake says to a conversation that carries no script.
pub const NO_SCRIPT_TEXT: &str =
    "This is the fake model. The conversation carries no script, so there is nothing to do.";
/// What the fake says once a script's steps have run out.
pub const CLOSING_TEXT: &str = "The script is complete.";
/// Characters per text delta unless a step says `chunk:`.
pub const DEFAULT_CHUNK: usize = 16;

/// The longest `slow:` a step may ask for, in milliseconds.
const MAX_SLOW_MS: u64 = 600_000;

/// A script that does not parse, or a step that cannot be carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    /// Line within the script, counting the opening line as 1; 0 when the
    /// problem is not on one line.
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "nanode fake script: {}", self.message)
        } else {
            write!(f, "nanode fake script: line {}: {}", self.line, self.message)
        }
    }
}

fn err(line: usize, message: impl Into<String>) -> ScriptError {
    ScriptError {
        line,
        message: message.into(),
    }
}

/// An HTTP failure a step asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    /// The status.
    pub status: u16,
    /// A 429 for a reached spend cap (`error_code`
    /// `enforced_spend_limit_reached`, no `retry-after`).
    pub spend_cap: bool,
}

impl Failure {
    /// The provider's `error.type` for the status.
    pub fn error_type(self) -> &'static str {
        error_type_for(self.status).unwrap_or("api_error")
    }
}

/// The provider's `error.type` for a status, or `None` for a status the
/// provider does not use.
pub fn error_type_for(status: u16) -> Option<&'static str> {
    Some(match status {
        400 => "invalid_request_error",
        401 => "authentication_error",
        402 => "billing_error",
        403 => "permission_error",
        404 => "not_found_error",
        409 => "conflict_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        500 => "api_error",
        504 => "timeout_error",
        529 => "overloaded_error",
        _ => return None,
    })
}

/// One parsed directive.
#[derive(Debug, Clone, PartialEq)]
enum Directive {
    Say(String),
    Think(String),
    Bash(String),
    Tool { name: String, input: Value },
    EchoResult,
    Recall(String),
    Slow(u64),
    Chunk(usize),
    Error(Failure),
    ErrorOnce(Failure),
    Hang,
    StreamError(Failure),
}

#[derive(Debug, Clone, PartialEq)]
struct Step {
    number: usize,
    directives: Vec<(usize, Directive)>,
}

/// A parsed script.
#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    steps: Vec<Step>,
    /// The script's text, used to key `error-once`.
    pub text: String,
}

/// A content block the fake will send.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    /// A text block.
    Text(String),
    /// A thinking block with a dummy signature.
    Thinking(String),
    /// A tool-use block; the id is given when the answer is built.
    ToolUse {
        /// The tool.
        name: String,
        /// Its input object.
        input: Value,
    },
}

/// What happens after the blocks in a plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// `message_delta` and `message_stop`.
    Complete,
    /// Stall with the stream open until the client goes away.
    Hang,
    /// An `event: error` with this failure's type, then the end of the
    /// stream.
    StreamError(Failure),
}

/// What to answer one call with.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The step used, counting from 1; `None` for the fixed answers.
    pub step: Option<usize>,
    /// Content blocks, in order.
    pub blocks: Vec<Block>,
    /// How the answer ends.
    pub ending: Ending,
    /// Answer with this HTTP failure instead of content.
    pub failure: Option<Failure>,
    /// Answer with this failure only the first time this step is reached.
    pub failure_once: Option<Failure>,
    /// Pause before each delta.
    pub delay: Duration,
    /// Characters per text delta.
    pub chunk: usize,
}

impl Plan {
    fn text(step: Option<usize>, text: &str) -> Self {
        Self {
            step,
            blocks: vec![Block::Text(text.to_owned())],
            ending: Ending::Complete,
            failure: None,
            failure_once: None,
            delay: Duration::ZERO,
            chunk: DEFAULT_CHUNK,
        }
    }
}

/// The text of a message's `content`: the string, or its `text` blocks
/// joined by newlines.
pub fn message_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The plan for this call of a conversation (`messages` as sent).
pub fn plan_for(messages: &[Value], system: Option<&Value>) -> Result<Plan, ScriptError> {
    let Some((index, script)) = find_script(messages)? else {
        return Ok(Plan::text(None, NO_SCRIPT_TEXT));
    };
    let call = 1 + messages[index + 1..]
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
        .count();
    let Some(step) = script.steps.get(call - 1) else {
        return Ok(Plan::text(Some(call), CLOSING_TEXT));
    };
    let mut plan = Plan {
        step: Some(call),
        blocks: Vec::new(),
        ending: Ending::Complete,
        failure: None,
        failure_once: None,
        delay: Duration::ZERO,
        chunk: DEFAULT_CHUNK,
    };
    for (line, d) in &step.directives {
        if plan.ending != Ending::Complete {
            return Err(err(
                *line,
                "nothing may follow `hang` or `stream-error` in a step",
            ));
        }
        match d {
            Directive::Say(t) => plan.blocks.push(Block::Text(t.clone())),
            Directive::Think(t) => plan.blocks.push(Block::Thinking(t.clone())),
            Directive::Bash(c) => plan.blocks.push(Block::ToolUse {
                name: "bash".into(),
                input: serde_json::json!({ "command": c }),
            }),
            Directive::Tool { name, input } => plan.blocks.push(Block::ToolUse {
                name: name.clone(),
                input: input.clone(),
            }),
            Directive::EchoResult => {
                let text = last_tool_result(messages)
                    .ok_or_else(|| err(*line, "`echo-result`: the conversation has no tool result yet"))?;
                plan.blocks.push(Block::Text(text));
            }
            Directive::Recall(needle) => {
                let found = conversation_text(messages, system).contains(needle.as_str());
                plan.blocks.push(Block::Text(recall_text(needle, found)));
            }
            Directive::Slow(ms) => plan.delay = Duration::from_millis(*ms),
            Directive::Chunk(n) => plan.chunk = *n,
            Directive::Error(f) => plan.failure = Some(*f),
            Directive::ErrorOnce(f) => plan.failure_once = Some(*f),
            Directive::Hang => plan.ending = Ending::Hang,
            Directive::StreamError(f) => plan.ending = Ending::StreamError(*f),
        }
    }
    Ok(plan)
}

/// What `recall: <needle>` says.
pub fn recall_text(needle: &str, found: bool) -> String {
    format!("recall {needle:?}: {}", if found { "yes" } else { "no" })
}

/// Parses the script in `text` (which must contain [`SCRIPT_OPEN`]).
pub fn parse(text: &str) -> Result<Script, ScriptError> {
    let start = text
        .find(SCRIPT_OPEN)
        .ok_or_else(|| err(0, format!("no `{SCRIPT_OPEN}` in the message")))?;
    let mut lines = text[start..].lines().enumerate().map(|(i, l)| (i + 1, l));
    let (_, first) = lines.next().unwrap_or((1, ""));
    if first.trim_end() != SCRIPT_OPEN {
        return Err(err(1, format!("`{SCRIPT_OPEN}` must be alone on its line")));
    }
    let mut steps: Vec<Step> = Vec::new();
    let mut body = String::new();
    let mut closed = false;
    // The directive a `|` line continues: (step index, directive index).
    let mut continuable = false;
    let mut pending: Option<(usize, String, String)> = None; // (line, name, argument)
    for (n, raw) in lines {
        let line = raw.trim();
        if line == SCRIPT_CLOSE {
            closed = true;
            break;
        }
        body.push_str(raw);
        body.push('\n');
        if let Some(rest) = line.strip_prefix('|') {
            let Some((_, _, arg)) = pending.as_mut().filter(|_| continuable) else {
                return Err(err(n, "a `|` line must follow a directive that takes text"));
            };
            arg.push('\n');
            arg.push_str(rest.strip_prefix(' ').unwrap_or(rest));
            continue;
        }
        if let Some((l, name, arg)) = pending.take() {
            push_directive(&mut steps, l, &name, &arg)?;
        }
        continuable = false;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(num) = line
            .strip_suffix(':')
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            let number: usize = num
                .parse()
                .map_err(|_| err(n, format!("step number {num:?} is too large")))?;
            let expected = steps.len() + 1;
            if number != expected {
                return Err(err(n, format!("expected step {expected}, found step {number}")));
            }
            steps.push(Step {
                number,
                directives: Vec::new(),
            });
            continue;
        }
        if steps.is_empty() {
            return Err(err(
                n,
                format!("expected `1:` to start the first step, found {line:?}"),
            ));
        }
        let (name, arg) = match line.split_once(':') {
            Some((name, arg)) if is_name(name) => (name.to_owned(), arg.trim_start().to_owned()),
            _ if is_name(line) => (line.to_owned(), String::new()),
            _ => return Err(err(n, format!("not a directive: {line:?}"))),
        };
        continuable = matches!(name.as_str(), "say" | "think" | "bash" | "tool");
        pending = Some((n, name, arg));
    }
    if let Some((l, name, arg)) = pending.take() {
        push_directive(&mut steps, l, &name, &arg)?;
    }
    if !closed {
        return Err(err(0, format!("the script has no closing `{SCRIPT_CLOSE}` line")));
    }
    if steps.is_empty() {
        return Err(err(0, "the script has no steps"));
    }
    for step in &steps {
        check_step(step)?;
    }
    Ok(Script { steps, text: body })
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

fn push_directive(steps: &mut [Step], line: usize, name: &str, arg: &str) -> Result<(), ScriptError> {
    let text = |what: &str| {
        if arg.trim().is_empty() {
            Err(err(line, format!("`{what}` needs text")))
        } else {
            Ok(arg.to_owned())
        }
    };
    let none = |d: Directive| {
        if arg.is_empty() {
            Ok(d)
        } else {
            Err(err(line, format!("`{name}` takes no argument")))
        }
    };
    let directive =
        match name {
            "say" => Directive::Say(text("say")?),
            "think" => Directive::Think(text("think")?),
            "bash" => Directive::Bash(text("bash")?),
            "tool" => {
                let arg = arg.trim();
                let (tool, json) = arg
                    .split_once(char::is_whitespace)
                    .ok_or_else(|| err(line, "`tool` needs a name and a JSON object: `tool: <name> {…}`"))?;
                let input: Value = serde_json::from_str(json.trim())
                    .map_err(|e| err(line, format!("`tool: {tool}`: the input is not JSON: {e}")))?;
                if !input.is_object() {
                    return Err(err(
                        line,
                        format!("`tool: {tool}`: the input must be a JSON object"),
                    ));
                }
                Directive::Tool {
                    name: tool.to_owned(),
                    input,
                }
            }
            "echo-result" => none(Directive::EchoResult)?,
            "recall" => Directive::Recall(text("recall")?),
            "slow" => {
                let ms: u64 = arg
                    .trim()
                    .parse()
                    .map_err(|_| err(line, format!("`slow` needs milliseconds, found {arg:?}")))?;
                if ms > MAX_SLOW_MS {
                    return Err(err(line, format!("`slow` is at most {MAX_SLOW_MS} ms")));
                }
                Directive::Slow(ms)
            }
            "chunk" => {
                let n: usize =
                    arg.trim().parse().ok().filter(|n| *n > 0).ok_or_else(|| {
                        err(line, format!("`chunk` needs a positive number, found {arg:?}"))
                    })?;
                Directive::Chunk(n)
            }
            "error" => Directive::Error(failure(line, name, arg)?),
            "error-once" => Directive::ErrorOnce(failure(line, name, arg)?),
            "stream-error" => Directive::StreamError(failure(line, name, arg)?),
            "hang" => none(Directive::Hang)?,
            other => return Err(err(line, format!("unknown directive `{other}`"))),
        };
    let step = steps
        .last_mut()
        .ok_or_else(|| err(line, "a directive outside a step"))?;
    step.directives.push((line, directive));
    Ok(())
}

fn failure(line: usize, name: &str, arg: &str) -> Result<Failure, ScriptError> {
    let arg = arg.trim();
    if arg == "spend-cap" {
        return Ok(Failure {
            status: 429,
            spend_cap: true,
        });
    }
    let status: u16 = arg.parse().map_err(|_| {
        err(
            line,
            format!("`{name}` needs an HTTP status or `spend-cap`, found {arg:?}"),
        )
    })?;
    if error_type_for(status).is_none() {
        return Err(err(
            line,
            format!("`{name}`: the provider never answers with status {status}"),
        ));
    }
    Ok(Failure {
        status,
        spend_cap: false,
    })
}

/// Rules about combinations within one step.
fn check_step(step: &Step) -> Result<(), ScriptError> {
    let first_line = step.directives.first().map_or(0, |(l, _)| *l);
    let has = |f: &dyn Fn(&Directive) -> bool| step.directives.iter().find(|(_, d)| f(d)).map(|(l, _)| *l);
    let content = has(&|d| {
        matches!(
            d,
            Directive::Say(_)
                | Directive::Think(_)
                | Directive::Bash(_)
                | Directive::Tool { .. }
                | Directive::EchoResult
                | Directive::Recall(_)
        )
    });
    let error = has(&|d| matches!(d, Directive::Error(_)));
    let error_once = has(&|d| matches!(d, Directive::ErrorOnce(_)));
    let ending = has(&|d| matches!(d, Directive::Hang | Directive::StreamError(_)));
    if step.directives.is_empty() {
        return Err(err(0, format!("step {} is empty", step.number)));
    }
    if let Some(l) = error {
        if content.is_some() || error_once.is_some() || ending.is_some() {
            return Err(err(
                l,
                "`error` answers the whole call; it cannot share a step with content, `error-once`, `hang` or `stream-error`",
            ));
        }
        if step
            .directives
            .iter()
            .filter(|(_, d)| matches!(d, Directive::Error(_)))
            .count()
            > 1
        {
            return Err(err(l, "one `error` per step"));
        }
        return Ok(());
    }
    if let Some(l) = error_once {
        if content.is_none() && ending.is_none() {
            return Err(err(l, "`error-once` needs content (or `hang`) for the retry"));
        }
    }
    if content.is_none() && ending.is_none() {
        return Err(err(first_line, format!("step {} has no content", step.number)));
    }
    Ok(())
}

/// The newest user message carrying a script, and the parsed script.
fn find_script(messages: &[Value]) -> Result<Option<(usize, Script)>, ScriptError> {
    for (i, m) in messages.iter().enumerate().rev() {
        if m.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let text = message_text(m);
        if text.contains(SCRIPT_OPEN) {
            return parse(&text).map(|s| Some((i, s)));
        }
    }
    Ok(None)
}

/// The text of the newest `tool_result` block.
fn last_tool_result(messages: &[Value]) -> Option<String> {
    messages.iter().rev().find_map(|m| {
        let blocks = m.get("content")?.as_array()?;
        let block = blocks
            .iter()
            .rev()
            .find(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))?;
        Some(match block.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        })
    })
}

/// Everything the model could have read so far, with every script removed
/// (so a needle is never found in the script that names it).
fn conversation_text(messages: &[Value], system: Option<&Value>) -> String {
    let mut all = String::new();
    if let Some(s) = system {
        collect_strings(s, &mut all);
    }
    for m in messages {
        if let Some(c) = m.get("content") {
            collect_strings(c, &mut all);
        }
    }
    strip_scripts(&all)
}

/// Every string value inside `v` (text, tool inputs, tool results), one
/// per line.
fn collect_strings(v: &Value, out: &mut String) {
    match v {
        Value::String(s) => {
            out.push_str(s);
            out.push('\n');
        }
        Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

fn strip_scripts(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for line in text.lines() {
        let t = line.trim();
        if !inside && line.contains(SCRIPT_OPEN) {
            inside = true;
            continue;
        }
        if inside {
            if t == SCRIPT_CLOSE {
                inside = false;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(text: &str) -> Value {
        json!({"role": "user", "content": text})
    }

    fn assistant() -> Value {
        json!({"role": "assistant", "content": [{"type": "text", "text": "ok"}]})
    }

    const TWO: &str = "do it\n[[nanode-fake-script\n1:\n  say: one\n  bash: echo hi\n2:\n  say: two\n]]\n";

    #[test]
    fn picks_the_step_by_assistant_count() {
        let p = plan_for(&[user(TWO)], None).expect("plan");
        assert_eq!(p.step, Some(1));
        assert_eq!(p.blocks.len(), 2);
        let p = plan_for(&[user(TWO), assistant(), user("result")], None).expect("plan");
        assert_eq!(p.blocks, vec![Block::Text("two".into())]);
        let p = plan_for(
            &[user(TWO), assistant(), user("r"), assistant(), user("again")],
            None,
        )
        .expect("plan");
        assert_eq!(p.blocks, vec![Block::Text(CLOSING_TEXT.into())]);
        assert_eq!(p.step, Some(3));
    }

    #[test]
    fn no_script_gets_the_fixed_answer() {
        let p = plan_for(&[user("hello")], None).expect("plan");
        assert_eq!(p.step, None);
        assert_eq!(p.blocks, vec![Block::Text(NO_SCRIPT_TEXT.into())]);
    }

    #[test]
    fn unknown_directive_is_named() {
        let e = parse("[[nanode-fake-script\n1:\n  sya: hi\n]]").expect_err("fails");
        assert_eq!(e.line, 3);
        assert!(e.to_string().contains("unknown directive `sya`"), "{e}");
    }

    #[test]
    fn strict_structure() {
        for (bad, why) in [
            ("[[nanode-fake-script\n2:\n say: x\n]]", "expected step 1"),
            ("[[nanode-fake-script\n say: x\n]]", "expected `1:`"),
            ("[[nanode-fake-script\n1:\n say: x\n", "no closing"),
            ("[[nanode-fake-script\n1:\n]]", "empty"),
            ("[[nanode-fake-script\n1:\n slow: 5\n]]", "no content"),
            ("[[nanode-fake-script\n1:\n error: 418\n]]", "never answers"),
            ("[[nanode-fake-script\n1:\n error: 529\n say: x\n]]", "whole call"),
            ("[[nanode-fake-script\n1:\n error-once: 529\n]]", "needs content"),
            ("[[nanode-fake-script\n1:\n tool: x [1]\n]]", "JSON object"),
            ("[[nanode-fake-script\n1:\n tool: x {nope}\n]]", "not JSON"),
            ("[[nanode-fake-script\n1:\n chunk: 0\n say: x\n]]", "positive"),
            ("[[nanode-fake-script\n1:\n hang: now\n]]", "no argument"),
            ("[[nanode-fake-script\n1:\n | x\n]]", "`|` line"),
            (
                "[[nanode-fake-script trailing\n1:\n say: x\n]]",
                "alone on its line",
            ),
        ] {
            let e = parse(bad).expect_err(bad);
            assert!(e.to_string().contains(why), "{bad:?}: {e}");
        }
    }

    #[test]
    fn continuation_lines_and_brackets_in_bash() {
        let s = parse("[[nanode-fake-script\n1:\n  bash: if [[ -f a ]]; then\n  |   echo yes\n  | fi\n]]")
            .expect("parses");
        assert_eq!(
            s.steps[0].directives[0].1,
            Directive::Bash("if [[ -f a ]]; then\n  echo yes\nfi".into())
        );
    }

    #[test]
    fn hang_must_end_a_step() {
        let p = plan_for(&[user("[[nanode-fake-script\n1:\n hang\n say: x\n]]")], None).expect_err("fails");
        assert!(p.message.contains("nothing may follow"), "{p}");
    }

    #[test]
    fn recall_ignores_the_script() {
        let msgs = [
            user("the word is zebra"),
            assistant(),
            user("[[nanode-fake-script\n1:\n recall: zebra\n recall: giraffe\n]]"),
        ];
        let p = plan_for(&msgs, None).expect("plan");
        assert_eq!(
            p.blocks,
            vec![
                Block::Text(recall_text("zebra", true)),
                Block::Text(recall_text("giraffe", false))
            ]
        );
    }

    #[test]
    fn echo_result_reads_the_last_tool_result() {
        let msgs = [
            user("[[nanode-fake-script\n1:\n bash: ls\n2:\n echo-result\n]]"),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t", "name": "bash", "input": {}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": [{"type": "text", "text": "a.txt"}]}]}),
        ];
        let p = plan_for(&msgs, None).expect("plan");
        assert_eq!(p.blocks, vec![Block::Text("a.txt".into())]);
        let e = plan_for(&msgs[..1], None)
            .map(|_| ())
            .and_then(|()| plan_for(&[user("[[nanode-fake-script\n1:\n echo-result\n]]")], None).map(|_| ()));
        assert!(e.expect_err("no result").message.contains("no tool result"));
    }
}
