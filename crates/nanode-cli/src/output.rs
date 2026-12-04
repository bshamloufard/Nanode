//! Printing what a connection reports: for people (one line per event,
//! streamed text as it arrives, tool output indented), or with `--json`
//! one JSON object per line, exactly as received.

use std::io::Write as _;
use std::ops::ControlFlow;

use nanode_proto::common::DeltaKind;
use nanode_proto::events::{Delta, Event, EventData, ItemDetail};
use serde_json::Value;

use crate::client::Handler;
use crate::log::{DeltaOutcome, ThreadLog};

/// Indent of tool output.
const OUTPUT_INDENT: &str = "    ";

/// Where streamed text is being printed.
#[derive(Debug)]
struct Streaming {
    item_id: String,
    kind: DeltaKind,
    at_line_start: bool,
}

/// Prints to stdout.
#[derive(Debug, Default)]
pub struct Printer {
    json: bool,
    streaming: Option<Streaming>,
    /// Items whose text or output was streamed, so `item.completed` does
    /// not print it again.
    streamed: std::collections::HashSet<String>,
}

/// Writes one line to stdout and flushes it, so a reader sees it at once.
pub fn line(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

/// Writes a JSON value as one line.
pub fn json_line(value: &Value) {
    line(&value.to_string());
}

fn indent(text: &str, prefix: &str) -> String {
    text.lines()
        .map(|l| format!("{prefix}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `$1.23` from micro-dollars.
pub fn dollars(micros: i64) -> String {
    format!("${:.4}", micros as f64 / 1_000_000.0)
}

impl Printer {
    /// A printer for people, or for programs with `json`.
    pub fn new(json: bool) -> Self {
        Self {
            json,
            ..Self::default()
        }
    }

    /// Whether it prints JSON.
    pub fn is_json(&self) -> bool {
        self.json
    }

    fn end_stream(&mut self) {
        if let Some(s) = self.streaming.take()
            && !s.at_line_start
        {
            line("");
        }
    }

    fn write_stream(&mut self, item_id: &str, kind: &DeltaKind, text: &str) {
        let same = self
            .streaming
            .as_ref()
            .is_some_and(|s| s.item_id == item_id && s.kind == *kind);
        if !same {
            self.end_stream();
            let label = match kind {
                DeltaKind::Text => "agent: ",
                DeltaKind::Reasoning => "thinking: ",
                _ => "",
            };
            print!("{label}");
            self.streaming = Some(Streaming {
                item_id: item_id.to_owned(),
                kind: kind.clone(),
                at_line_start: label.is_empty(),
            });
        }
        let Some(s) = self.streaming.as_mut() else {
            return;
        };
        let pad = if s.kind == DeltaKind::ToolOutput {
            OUTPUT_INDENT
        } else {
            ""
        };
        let mut out = String::new();
        for c in text.chars() {
            if s.at_line_start {
                out.push_str(pad);
            }
            out.push(c);
            s.at_line_start = c == '\n';
        }
        let mut stdout = std::io::stdout().lock();
        let _ = write!(stdout, "{out}");
        let _ = stdout.flush();
        self.streamed.insert(item_id.to_owned());
    }

    /// One event, for people.
    pub fn event(&mut self, event: &Event) {
        let seq = event.seq;
        let parsed = event.parse();
        let text = match &parsed {
            Ok(EventData::ItemStarted(i)) => {
                if let ItemDetail::ToolCall(_) = &i.item.detail {
                    self.end_stream();
                    line(&format!("  $ {}", i.item.title));
                }
                return;
            }
            Ok(EventData::ItemCompleted(i)) => {
                let streamed = self.streamed.remove(&i.item.id);
                if self.streaming.as_ref().is_some_and(|s| s.item_id == i.item.id) {
                    self.end_stream();
                }
                match &i.item.detail {
                    ItemDetail::AgentMessage(t) if !streamed => Some(format!("agent: {}", t.text)),
                    ItemDetail::Reasoning(t) if !streamed && !t.text.is_empty() => {
                        Some(format!("thinking: {}", t.text))
                    }
                    ItemDetail::ToolCall(c) => {
                        let status = match c.exit_code {
                            Some(code) => format!("{} (exit {code})", c.status.as_str()),
                            None => c.status.as_str().to_owned(),
                        };
                        let mut s = String::new();
                        if !streamed
                            && let Some(out) = &c.output
                            && !out.text.is_empty()
                        {
                            s.push_str(&indent(out.text.trim_end(), OUTPUT_INDENT));
                            s.push('\n');
                        }
                        s.push_str(&format!("{OUTPUT_INDENT}[{status}]"));
                        Some(s)
                    }
                    _ => None,
                }
            }
            _ => {
                self.end_stream();
                Some(describe(event, parsed.as_ref().ok()))
            }
        };
        if let Some(text) = text {
            if text.starts_with("agent:") || text.starts_with("thinking:") || text.starts_with(OUTPUT_INDENT)
            {
                line(&text);
            } else {
                line(&format!("[{seq}] {text}"));
            }
        }
    }
}

/// A one-line description of an event that is not an item.
pub fn describe(event: &Event, parsed: Option<&EventData>) -> String {
    match parsed {
        Some(EventData::ThreadCreated(t)) => {
            let repo = t
                .repo
                .as_ref()
                .map(|r| {
                    format!(
                        " on {}/{}@{}",
                        r.owner,
                        r.name,
                        r.base_branch.as_deref().unwrap_or("?")
                    )
                })
                .unwrap_or_default();
            format!("thread created: {}{repo} ({})", t.title, t.model)
        }
        Some(EventData::MessageUser(m)) => format!("you: {}", indent(&m.text, "  ").trim_start()),
        Some(EventData::TriggerReceived(t)) => format!("trigger ({}): {}", t.source.as_str(), t.summary),
        Some(EventData::ThreadState(s)) => format!("thread {} ({})", s.state.as_str(), s.reason.as_str()),
        Some(EventData::TurnStarted(_)) => "turn started".to_owned(),
        Some(EventData::InputConsumed(c)) => format!("message {} taken into the turn", c.input_seq),
        Some(EventData::InputCancelled(c)) => {
            format!("messages {:?} cancelled ({})", c.input_seqs, c.reason.as_str())
        }
        Some(EventData::TurnCompleted(t)) => {
            let mut s = format!("turn {}", t.status.as_str());
            if let Some(by) = &t.aborted_by {
                s.push_str(&format!(" by {}", by.as_str()));
            }
            if let Some(e) = &t.error {
                s.push_str(&format!(": {} ({})", e.message, e.code.as_str()));
            }
            if let Some(u) = &t.usage {
                s.push_str(&format!(
                    "; {} in, {} out tokens, {} model calls, {}",
                    u.input_tokens,
                    u.output_tokens,
                    u.model_calls,
                    dollars(u.model_cost_usd_micros)
                ));
            }
            s
        }
        Some(EventData::ApprovalRequested(a)) => format!(
            "approval needed ({}): {}\n    nanode approve {} {}",
            a.kind.as_str(),
            a.summary,
            event.thread_id,
            a.approval_id
        ),
        Some(EventData::ApprovalResolved(a)) => format!(
            "approval {} {} by {}",
            a.approval_id,
            a.decision.as_str(),
            a.by.as_str()
        ),
        Some(EventData::ArtifactCreated(a)) => format!(
            "{}: {}{}",
            a.kind.as_str().replace('_', " "),
            a.title,
            a.url.as_deref().map(|u| format!(" {u}")).unwrap_or_default()
        ),
        Some(EventData::Notice(n)) => format!("{} {}: {}", n.level.as_str(), n.code.as_str(), n.message),
        Some(EventData::ThreadRestored(r)) => format!("thread restored from capsule {}", r.capsule_n),
        Some(EventData::CapsuleWritten(c)) => format!("capsule {} written ({} bytes)", c.capsule_n, c.bytes),
        Some(EventData::ContextCompacted(c)) => {
            format!(
                "context compacted: {} to {} tokens",
                c.tokens_before, c.tokens_after
            )
        }
        _ => event.event_type.clone(),
    }
}

impl Handler for Printer {
    fn record(&mut self, raw: &Value) {
        if self.json {
            json_line(raw);
            return;
        }
        if let Some(kind) = raw["client"].as_str() {
            self.end_stream();
            let detail = match kind {
                "gap" => format!(
                    "missed events {} to {}; resubscribing",
                    raw["expected"], raw["got"]
                ),
                "resubscribed" => format!("resubscribed after {}", raw["after_seq"]),
                "reconnected" => "reconnected".to_owned(),
                "deleted" => "the thread was deleted".to_owned(),
                other => other.to_owned(),
            };
            line(&format!("-- {detail}"));
        }
    }

    fn applied(&mut self, _log: &ThreadLog, event: &Event) -> ControlFlow<()> {
        if !self.json {
            self.event(event);
        }
        ControlFlow::Continue(())
    }

    fn delta(&mut self, _log: &ThreadLog, delta: &Delta, outcome: &DeltaOutcome) {
        if !self.json && *outcome == DeltaOutcome::Appended {
            self.write_stream(&delta.item_id, &delta.kind, &delta.text);
        }
    }
}
