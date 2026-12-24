//! Printing what a connection reports: for people (one line per event,
//! streamed text as it arrives, tool output indented), or with `--json`
//! one JSON object per line, exactly as received.

use std::io::Write as _;
use std::ops::ControlFlow;

use chrono::{DateTime, Utc};
use nanode_proto::common::{DeltaKind, TaskInfo};
use nanode_proto::events::{Delta, Event, EventData, ItemDetail, ToolCall, ToolChannel, TriggerSource};
use serde::Serialize;
use serde_json::Value;

use crate::client::Handler;
use crate::log::{DeltaOutcome, ThreadLog};

/// Indent of tool output.
const OUTPUT_INDENT: &str = "    ";
/// What a subagent's tool calls are indented by, besides the main agent's.
const SUBAGENT_INDENT: &str = "    ";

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
    /// Tasks seen to end: a later `task.ended` for one (`lost`, from a
    /// daemon on a replaced machine) is not printed (events.md).
    ended_tasks: std::collections::HashSet<String>,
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

/// Writes `value` as one line of JSON, its keys in order.
pub fn json(value: &impl Serialize) -> anyhow::Result<()> {
    json_line(&serde_json::to_value(value)?);
    Ok(())
}

/// Writes a text frame from the server as one line of JSON. One that is not
/// JSON is ignored, as it is everywhere else.
pub fn json_frame(text: &str) {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => json_line(&value),
        Err(e) => tracing::debug!(error = %e, "a text frame that is not JSON; ignored"),
    }
}

/// Writes text to stdout as it is, with no newline of its own.
pub fn raw_text(text: &str) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())?;
    out.flush()
}

fn indent(text: &str, prefix: &str) -> String {
    text.lines()
        .map(|l| format!("{prefix}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `$1.2345` from micro-dollars.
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

/// A duration for people: `850 ms`, `12.3 s`, `4m05s`, `2h03m`.
pub fn duration(ms: u64) -> String {
    let secs = ms / 1000;
    if ms < 1000 {
        format!("{ms} ms")
    } else if secs < 60 {
        format!("{}.{} s", secs, (ms % 1000) / 100)
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

/// How long ago, in one unit: `5s`, `3m`, `2h`, `4d`.
fn age(since: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - since).num_seconds().max(0);
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

/// What a task shows as: its title, or its command when it has none.
fn task_label<'a>(title: &'a str, command: &'a str) -> &'a str {
    if title.trim().is_empty() { command } else { title }
}

/// One line of `nanode tasks`: id, state, exit code, age, whether the
/// agent is told when it ends, and its title (or command).
pub fn task_row(task: &TaskInfo, now: DateTime<Utc>) -> String {
    let exit = task
        .exit_code
        .map(|c| c.to_string())
        .unwrap_or_else(|| "-".to_owned());
    let notify = if task.notify { "notify" } else { "-" };
    format!(
        "{:<12} {:<9} {:>4} {:>4} {:<6} {}",
        task.task_id,
        task.state.as_str(),
        exit,
        age(task.started_at, now),
        notify,
        task_label(&task.title, &task.command)
    )
}

/// The indent of a tool call's lines: deeper for a subagent's.
fn call_indent(call: &ToolCall) -> &'static str {
    if call.agent_id.is_some() {
        SUBAGENT_INDENT
    } else {
        ""
    }
}

/// The line that starts a tool call: `$ title` for the main agent's,
/// `[subagent] $ title` under it for a subagent's, `subagent: title` for a
/// `run_subagent` call (whose title is the subagent's).
fn call_started(call: &ToolCall, title: &str) -> String {
    let indent = call_indent(call);
    match (&call.channel, call.agent_id.is_some()) {
        (ToolChannel::Agent, _) => format!("  {indent}subagent: {title}"),
        (_, true) => format!("  {indent}[subagent] $ {title}"),
        (_, false) => format!("  $ {title}"),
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
            self.streamed.insert(item_id.to_owned());
        }
        let Some(s) = self.streaming.as_mut() else {
            return;
        };
        if s.kind == DeltaKind::ToolOutput {
            let mut indented = String::with_capacity(text.len() + OUTPUT_INDENT.len());
            for piece in text.split_inclusive('\n') {
                if s.at_line_start {
                    indented.push_str(OUTPUT_INDENT);
                }
                indented.push_str(piece);
                s.at_line_start = piece.ends_with('\n');
            }
            let _ = raw_text(&indented);
        } else {
            if !text.is_empty() {
                s.at_line_start = text.ends_with('\n');
            }
            let _ = raw_text(text);
        }
    }

    /// One event, for people.
    pub fn event(&mut self, event: &Event) {
        let seq = event.seq;
        let parsed = event.parse();
        let text = match &parsed {
            Ok(EventData::ItemStarted(i)) => {
                if let ItemDetail::ToolCall(c) = &i.item.detail {
                    self.end_stream();
                    line(&call_started(c, &i.item.title));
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
                        let pad = format!("{OUTPUT_INDENT}{}", call_indent(c));
                        let mut s = String::new();
                        if !streamed
                            && let Some(out) = &c.output
                            && !out.text.is_empty()
                        {
                            s.push_str(&indent(out.text.trim_end(), &pad));
                            s.push('\n');
                        }
                        s.push_str(&format!("{pad}[{status}]"));
                        Some(s)
                    }
                    _ => None,
                }
            }
            Ok(EventData::TaskEnded(t)) if !self.ended_tasks.insert(t.task_id.clone()) => return,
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
        Some(EventData::TriggerReceived(t)) if t.source == TriggerSource::Thread => {
            // The text is Nanode's words, a blank line, then the task the
            // other thread's agent gave (daemon-protocol.md, Starting a
            // thread): the task is what a person wants to see.
            let task = t
                .text
                .split_once("\n\n")
                .map_or(t.text.as_str(), |(_, task)| task);
            let parent = t
                .reference
                .get("parent_thread_id")
                .and_then(Value::as_str)
                .map(|p| format!(" (thread {p})"))
                .unwrap_or_default();
            format!("{}{parent}:\n{}", t.summary, indent(task, "  "))
        }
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
        Some(EventData::TaskStarted(t)) => {
            let notify = if t.notify {
                " (the agent is told when it ends)"
            } else {
                ""
            };
            format!(
                "task {} started: {}{notify}",
                t.task_id,
                task_label(&t.title, &t.command)
            )
        }
        Some(EventData::TaskEnded(t)) => {
            let mut s = format!("task {} {}", t.task_id, t.status.as_str().replace('_', " "));
            if let Some(code) = t.exit_code {
                s.push_str(&format!(" (exit {code})"));
            }
            if let Some(by) = &t.stopped_by {
                s.push_str(&format!(" by the {}", by.as_str()));
            }
            s.push_str(&format!(" after {}", duration(t.duration_ms)));
            s
        }
        Some(EventData::ThreadSpawned(t)) => format!("started thread {}: {}", t.thread_id, t.title),
        _ => event.event_type.clone(),
    }
}

impl Handler for Printer {
    fn received(&mut self, text: &str) {
        if self.json {
            json_frame(text);
        }
    }

    fn record(&mut self, record: &Value) {
        if self.json {
            json_line(record);
            return;
        }
        if let Some(kind) = record["client"].as_str() {
            self.end_stream();
            let detail = match kind {
                "gap" => format!(
                    "missed events {} to {}; resubscribing",
                    record["expected"], record["got"]
                ),
                "resubscribed" => format!("resubscribed after {}", record["after_seq"]),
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

    fn described(ty: &str, data: Value) -> String {
        let event: Event = serde_json::from_value(json!({
            "thread_id": "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7d", "seq": 7,
            "ts": "2026-12-03T01:02:03.123Z", "type": ty, "data": data
        }))
        .unwrap();
        let parsed = event.parse();
        assert!(parsed.is_ok(), "{ty}: {parsed:?}");
        describe(&event, parsed.ok().as_ref())
    }

    #[test]
    fn background_tasks_are_shown_starting_and_ending() {
        assert_eq!(
            described(
                "task.started",
                json!({"task_id": "t-abc", "title": "Dev server", "command": "npm run dev", "notify": false})
            ),
            "task t-abc started: Dev server"
        );
        assert_eq!(
            described(
                "task.started",
                json!({"task_id": "t-b", "title": "", "command": "cargo test", "notify": true,
                       "item_id": "call_1"})
            ),
            "task t-b started: cargo test (the agent is told when it ends)"
        );
        assert_eq!(
            described(
                "task.ended",
                json!({"task_id": "t-b", "status": "exited", "exit_code": 101, "duration_ms": 12_345})
            ),
            "task t-b exited (exit 101) after 12.3 s"
        );
        assert_eq!(
            described(
                "task.ended",
                json!({"task_id": "t-abc", "status": "stopped", "stopped_by": "user", "duration_ms": 245_000})
            ),
            "task t-abc stopped by the user after 4m05s"
        );
        assert_eq!(
            described(
                "task.ended",
                json!({"task_id": "t-c", "status": "timed_out", "duration_ms": 7_380_000})
            ),
            "task t-c timed out after 2h03m"
        );
    }

    #[test]
    fn a_task_s_second_end_is_not_printed() {
        let ended = |seq: i64, status: &str| -> Event {
            serde_json::from_value(json!({
                "thread_id": "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7d", "seq": seq,
                "ts": "2026-12-03T01:02:03.123Z", "type": "task.ended",
                "data": {"task_id": "t-1", "status": status, "duration_ms": 1}
            }))
            .unwrap()
        };
        let mut p = Printer::new(false);
        p.event(&ended(1, "exited"));
        assert!(p.ended_tasks.contains("t-1"));
        // The second end returns before printing; it leaves the set as it was.
        p.event(&ended(2, "lost"));
        assert_eq!(p.ended_tasks.len(), 1);
    }

    #[test]
    fn a_started_thread_is_shown_in_both_threads() {
        let child = "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7e";
        assert_eq!(
            described(
                "thread.spawned",
                json!({"thread_id": child, "title": "Date library", "item_id": "call_9"})
            ),
            format!("started thread {child}: Date library")
        );
        let parent = "0193a3c2-1f6e-7a4b-9c1d-2e3f4a5b6c7d";
        assert_eq!(
            described(
                "trigger.received",
                json!({"trigger_id": format!("thread:{parent}:k1"), "source": "thread",
                       "summary": "Started by \"Fix the login\"",
                       "ref": {"parent_thread_id": parent},
                       "text": "This thread was started by the agent working in the thread \"Fix the login\". \
                                Your task:\n\nPick a date library.\nCompare two."})
            ),
            format!(
                "Started by \"Fix the login\" (thread {parent}):\n  Pick a date library.\n  Compare two."
            )
        );
        // Other triggers as before.
        assert_eq!(
            described(
                "trigger.received",
                json!({"trigger_id": "ci:1", "source": "github_ci", "summary": "CI failed", "text": "x"})
            ),
            "trigger (github_ci): CI failed"
        );
    }

    fn call(agent_id: Option<&str>, channel: &str) -> ToolCall {
        serde_json::from_value(json!({
            "tool": "bash", "channel": channel, "input": {}, "status": "running", "agent_id": agent_id
        }))
        .unwrap()
    }

    #[test]
    fn a_subagent_s_calls_are_marked_and_indented() {
        assert_eq!(call_started(&call(None, "shell"), "ls"), "  $ ls");
        assert_eq!(
            call_started(&call(None, "agent"), "Read the parser"),
            "  subagent: Read the parser"
        );
        assert_eq!(
            call_started(&call(Some("call_7"), "shell"), "ls src"),
            "      [subagent] $ ls src"
        );
        assert_eq!(call_indent(&call(Some("call_7"), "files")), SUBAGENT_INDENT);
        assert_eq!(call_indent(&call(None, "files")), "");
    }

    #[test]
    fn a_task_row_has_its_columns() {
        let task: TaskInfo = serde_json::from_value(json!({
            "task_id": "t-abc", "title": "", "command": "npm run dev", "state": "exited", "exit_code": 1,
            "notify": true, "started_at": "2026-12-03T01:00:00.000Z", "ended_at": "2026-12-03T01:01:00.000Z",
            "output_bytes": 10
        }))
        .unwrap();
        let now = "2026-12-03T03:30:00Z".parse().unwrap();
        assert_eq!(
            task_row(&task, now),
            "t-abc        exited       1   2h notify npm run dev"
        );
        let running: TaskInfo = serde_json::from_value(json!({
            "task_id": "t-b", "title": "Dev server", "command": "npm run dev", "state": "running",
            "notify": false, "started_at": "2026-12-03T03:29:55.000Z", "output_bytes": 0
        }))
        .unwrap();
        assert_eq!(
            task_row(&running, now),
            "t-b          running      -   5s -      Dev server"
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
