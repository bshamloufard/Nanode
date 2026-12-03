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

/// What `nanode threads` shows in the state column: `waiting` for a
/// thread queued for a machine (client-protocol.md, `waiting_for_slot`),
/// else its state.
pub fn state_label(thread: &nanode_proto::client::Thread) -> &str {
    if thread.waiting_for_slot {
        "waiting"
    } else {
        thread.state.as_str()
    }
}

/// One `Usage` object on one line.
fn usage_line(u: &Value) -> String {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    let money = |k: &str| dollars(u[k].as_i64().unwrap_or(0));
    format!(
        "{} in, {} out, {} cache read, {} cache write tokens in {} model calls ({}); \
         sandbox {} s ({}); stored {} bytes",
        n("input_tokens"),
        n("output_tokens"),
        n("cache_read_tokens"),
        n("cache_write_tokens"),
        n("model_calls"),
        money("model_cost_usd_micros"),
        n("sandbox_secs"),
        money("sandbox_cost_usd_micros"),
        n("stored_bytes"),
    )
}

/// What `nanode usage` prints for people: a thread's `Usage` on one line,
/// or the account's total and then one line per thread.
pub fn usage_report(v: &Value) -> String {
    let Some(threads) = v["threads"].as_array() else {
        return usage_line(v);
    };
    let mut lines = vec![format!("total: {}", usage_line(&v["total"]))];
    for t in threads {
        lines.push(format!(
            "{} {}: {}",
            t["thread_id"].as_str().unwrap_or(""),
            t["title"].as_str().unwrap_or(""),
            usage_line(&t["usage"])
        ));
    }
    lines.join("\n")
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
        Some(EventData::GitPushed(p)) => {
            let short = |sha: &str| sha.chars().take(7).collect::<String>();
            let zero = |sha: &str| sha.bytes().all(|b| b == b'0');
            let what = if zero(&p.old_sha) {
                format!("created at {}", short(&p.new_sha))
            } else if zero(&p.new_sha) {
                format!("deleted (was {})", short(&p.old_sha))
            } else {
                format!("{}..{}", short(&p.old_sha), short(&p.new_sha))
            };
            let approval = p
                .approval_id
                .map(|id| format!(" (approval {id})"))
                .unwrap_or_default();
            format!("pushed to {}: {} {what}{approval}", p.repo, p.git_ref)
        }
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn usage(input: u64, sandbox_secs: u64) -> Value {
        json!({"input_tokens": input, "output_tokens": 2, "cache_read_tokens": 3, "cache_write_tokens": 4,
               "model_calls": 1, "model_cost_usd_micros": 1500, "sandbox_secs": sandbox_secs,
               "sandbox_cost_usd_micros": 250, "stored_bytes": 4096})
    }

    fn thread(state: &str, waiting: bool) -> nanode_proto::client::Thread {
        serde_json::from_value(json!({
            "id": "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7d", "title": "t", "model": "m", "state": state,
            "rev": 1, "last_seq": 1, "last_read_seq": 1,
            "last_activity_at": "2026-12-03T01:02:03.123Z", "created_at": "2026-12-03T01:02:03.123Z",
            "archived": false, "waiting_for_slot": waiting, "usage": usage(0, 0)
        }))
        .unwrap()
    }

    /// L1: a push the control plane saw GitHub accept, with its commits
    /// and the approval that let it through.
    #[test]
    fn a_push_is_shown_with_its_commits_and_approval() {
        let shown = |data: Value| {
            let event: Event = serde_json::from_value(json!({
                "thread_id": "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7d", "seq": 7,
                "ts": "2026-12-03T01:02:03.123Z", "type": "git.pushed", "data": data
            }))
            .unwrap();
            describe(&event, event.parse().ok().as_ref())
        };
        let (old, new, zero) = (
            "4b3a2918f7e6d5c4b3a2918f7e6d5c4b3a2918f7",
            "9f2c1e0b7a6d5c4b3a2918f7e6d5c4b3a2918f7e",
            "0".repeat(40),
        );
        assert_eq!(
            shown(
                json!({ "repo": "acme/web", "ref": "refs/heads/main", "old_sha": old, "new_sha": new,
                          "approval_id": "0193a6c5-0f00-7a1b-9c2d-4e5f6a7b8c01" })
            ),
            "pushed to acme/web: refs/heads/main 4b3a291..9f2c1e0 \
             (approval 0193a6c5-0f00-7a1b-9c2d-4e5f6a7b8c01)"
        );
        assert_eq!(
            shown(
                json!({ "repo": "acme/web", "ref": "refs/heads/nanode/x", "old_sha": zero, "new_sha": new })
            ),
            "pushed to acme/web: refs/heads/nanode/x created at 9f2c1e0"
        );
        assert_eq!(
            shown(
                json!({ "repo": "acme/web", "ref": "refs/heads/nanode/x", "old_sha": old, "new_sha": zero })
            ),
            "pushed to acme/web: refs/heads/nanode/x deleted (was 4b3a291)"
        );
    }

    #[test]
    fn a_waiting_thread_shows_as_waiting() {
        assert_eq!(state_label(&thread("cold", true)), "waiting");
        assert_eq!(state_label(&thread("warm", true)), "waiting");
        assert_eq!(state_label(&thread("cold", false)), "cold");
        assert_eq!(state_label(&thread("active", false)), "active");
    }

    #[test]
    fn usage_prints_a_thread_on_one_line_and_the_account_by_thread() {
        assert_eq!(
            usage_report(&usage(10, 7)),
            "10 in, 2 out, 3 cache read, 4 cache write tokens in 1 model calls ($0.0015); \
             sandbox 7 s ($0.0003); stored 4096 bytes"
        );
        let report = json!({
            "total": usage(30, 9),
            "threads": [
                {"thread_id": "a", "title": "First", "usage": usage(10, 7)},
                {"thread_id": "b", "title": "Second", "usage": usage(20, 2)},
            ]
        });
        let text = usage_report(&report);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].starts_with("total: 30 in,"), "{lines:?}");
        assert!(lines[1].starts_with("a First: 10 in,"), "{lines:?}");
        assert!(
            lines[2].starts_with("b Second: 20 in,") && lines[2].contains("sandbox 2 s"),
            "{lines:?}"
        );
    }
}
