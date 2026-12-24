//! A turn, from the harness's records: when it starts and ends, what of it
//! becomes items and events, and what a harness that exits means for it
//! (harness-pi.md, Turns and Crashes).

use std::time::Instant;

use chrono::Utc;
use nanode_proto::daemon::{HarnessStatus, InputKind};
use nanode_proto::events::{
    ContextCompacted, EventData, NoticeLevel, TurnCompleted, TurnStarted, TurnTrigger,
};
use nanode_proto::{ErrorInfo, HarnessUsage, TurnStatus, codes};
use serde_json::Value;
use uuid::Uuid;

use super::Core;
use super::inputs::Cmd;
use crate::harness::Output;
use crate::items::Items;
use crate::state::Outcome;

#[derive(Debug)]
pub(super) struct Turn {
    pub(super) id: Uuid,
    pub(super) started: Instant,
    pub(super) usage: HarnessUsage,
    /// `errorMessage` of the run's last assistant message, when it failed.
    pub(super) last_error: Option<String>,
    /// The turn's failure as the daemon names it (Claude Code: the plan's
    /// limit, a refused token), before `last_error`.
    pub(super) failure: Option<ErrorInfo>,
    /// The control plane closed it (`welcome.closed_turn_id`): its events
    /// are not sent.
    pub(super) closed_by_control: bool,
    /// The outbox tag of its `turn.started`.
    pub(super) started_tag: Option<u64>,
    /// That event was dropped unacknowledged.
    pub(super) started_dropped: bool,
}

impl Core {
    /// Pi holds a prompt that will open a turn (it is unanswered, or was
    /// answered `started`) and no turn is open yet.
    pub(super) fn turn_expected(&self) -> bool {
        self.turn.is_none() && (self.prompt_in_flight() || !self.pending_starts.is_empty())
    }

    /// Tells the forwarder the open turn and whether one is about to open,
    /// so it tags each model call with its turn (events.md, Usage).
    pub(super) fn publish_turn(&self) {
        let turn_id = self.turn.as_ref().map(|t| t.id);
        let expected = self.turn_expected();
        self.target.send_if_modified(|t| {
            let changed = t.turn_id != turn_id || t.turn_expected != expected;
            t.turn_id = turn_id;
            t.turn_expected = expected;
            changed
        });
    }

    /// Records the harness answered with at once (Claude Code's translator).
    pub(super) fn on_records(&mut self, records: Vec<Value>) {
        for record in records {
            self.on_record(&record);
        }
    }

    pub(super) fn on_pi(&mut self, generation: u64, output: Output) {
        if generation != self.pi_generation {
            return;
        }
        match output {
            Output::Record(record) => {
                self.last_activity = Utc::now();
                let claude = self.is_claude();
                let heard = match self.pi.as_mut() {
                    Some(running) => running.output(record),
                    // A Claude Code process being stopped: nothing it says
                    // now counts, and it has no translator left.
                    None if claude => return,
                    None => vec![crate::claude::Heard::Record(record)],
                };
                for heard in heard {
                    self.on_heard(heard);
                }
            }
            Output::Exited(how) => self.on_pi_exit(&how),
        }
    }

    pub(super) fn on_record(&mut self, r: &Value) {
        let kind = r.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "response" => self.on_pi_response(r),
            "agent_start" => self.on_agent_start(),
            "agent_settled" => {
                let aborted = r.get("aborted").and_then(Value::as_bool).unwrap_or(false);
                self.on_settled(aborted);
            }
            "message_start" => {
                if role(r) == "assistant" {
                    self.items.message_start(&r["message"]);
                }
            }
            "message_update" => {
                let outs = self
                    .items
                    .message_update(&r["assistantMessageEvent"], &self.redactor);
                self.emit_outs(outs);
            }
            "message_end" => match role(r) {
                "assistant" => self.on_assistant_end(&r["message"]),
                "user" => self.on_user_message(&r["message"]),
                _ => {}
            },
            "tool_execution_start" => {
                if let (Some(id), Some(tool)) = (
                    r.get("toolCallId").and_then(Value::as_str),
                    r.get("toolName").and_then(Value::as_str),
                ) {
                    self.calls.started(id, tool);
                }
                let outs = self.items.tool_start(r, &self.redactor);
                self.emit_outs(outs);
            }
            "tool_execution_update" => {
                let outs = self.items.tool_update(r, &self.redactor);
                self.emit_outs(outs);
            }
            "tool_execution_end" => {
                let tool = r.get("toolName").and_then(Value::as_str).unwrap_or("");
                if let Some(id) = r.get("toolCallId").and_then(Value::as_str) {
                    self.calls.ended(id);
                    // A subagent's items close before its call does, as
                    // they would have had it ended first: an aborted call
                    // ends at once, its child some time later.
                    if crate::items::starts_subagent(tool) {
                        self.end_child(&crate::items::item_id(id));
                    }
                }
                let outs = self.items.tool_end(r, &self.redactor);
                self.emit_outs(outs);
                if self.is_claude() && self.turn.is_some() {
                    self.claude_tool_ended(tool);
                }
            }
            "compaction_end" => {
                if !r.get("aborted").and_then(Value::as_bool).unwrap_or(false)
                    && let Some(result) = r.get("result").filter(|v| v.is_object())
                {
                    let data = EventData::ContextCompacted(ContextCompacted {
                        tokens_before: result["tokensBefore"].as_u64().unwrap_or(0),
                        tokens_after: result["estimatedTokensAfter"].as_u64().unwrap_or(0),
                        summary_chars: result["summary"]
                            .as_str()
                            .map_or(0, |s| nanode_proto::text::char_len(s) as u64),
                    });
                    if let Some(turn) = self.turn.as_ref().map(|t| t.id) {
                        self.emit(Some(turn), data);
                    }
                }
            }
            "auto_retry_start" => {
                let message = format!(
                    "A model call failed ({}); retry {} of {} in {} ms",
                    first_line(r["errorMessage"].as_str().unwrap_or("unknown error")),
                    r["attempt"].as_u64().unwrap_or(0),
                    r["maxAttempts"].as_u64().unwrap_or(0),
                    r["delayMs"].as_u64().unwrap_or(0),
                );
                self.notice(NoticeLevel::Warning, codes::MODEL_RETRY, &message);
            }
            "auto_retry_end" => {
                if r.get("success").and_then(Value::as_bool) == Some(false) {
                    let message = format!(
                        "Retries of a model call ran out: {}",
                        first_line(r["finalError"].as_str().unwrap_or("unknown error"))
                    );
                    self.notice(NoticeLevel::Error, codes::MODEL_RETRY_EXHAUSTED, &message);
                }
            }
            "extension_error" => {
                let message = format!(
                    "{} ({}): {}",
                    r["extensionPath"].as_str().unwrap_or("extension"),
                    r["event"].as_str().unwrap_or("?"),
                    r["error"].as_str().unwrap_or("unknown error")
                );
                self.notice(NoticeLevel::Error, codes::EXTENSION_ERROR, &message);
            }
            "extension_ui_request" => self.on_ui_request(r),
            _ => {}
        }
    }

    fn on_agent_start(&mut self) {
        if self.turn.is_some() {
            return;
        }
        let starts = std::mem::take(&mut self.pending_starts);
        let trigger = match starts.first() {
            Some((_, InputKind::Trigger)) => TurnTrigger::Trigger,
            _ => TurnTrigger::User,
        };
        let seqs: Vec<i64> = starts.iter().map(|(s, _)| *s).collect();
        for held in &mut self.handed {
            if seqs.contains(&held.input.seq) {
                held.in_turn_started = true;
            }
        }
        let id = Uuid::now_v7();
        self.changes += 1;
        self.turn = Some(Turn {
            id,
            started: Instant::now(),
            usage: HarnessUsage::default(),
            last_error: None,
            failure: None,
            closed_by_control: false,
            started_tag: None,
            started_dropped: false,
        });
        self.items = Items::for_turn(id);
        self.child_items.clear();
        self.ended_children.clear();
        // Its subagents start as the main Pi did, on its model.
        self.agents.turn_started(id, self.launch());
        self.publish_turn();
        // Staged, then the inputs Pi already wrote to its session settled
        // (below), then sent. The usual input is not written yet (Pi emits
        // `agent_start` before the user `message_end`) and is settled after
        // this event has gone, in `on_user_message`: a daemon killed in
        // between keeps the mark below it and is sent it again
        // (events.md, guarantee 12).
        let staged = self.stage(
            Some(id),
            EventData::TurnStarted(TurnStarted {
                trigger,
                input_seqs: seqs,
            }),
        );
        if let Some(turn) = self.turn.as_mut() {
            turn.started_tag = staged.as_ref().map(|(_, tag)| *tag);
        }
        // Inputs Pi wrote to the session before this point are settled now
        // that the event recording their fate exists.
        let seen: Vec<i64> = self
            .handed
            .iter()
            .filter(|h| h.seen && h.in_turn_started)
            .map(|h| h.input.seq)
            .collect();
        if !seen.is_empty() {
            self.handed.retain(|h| !(h.seen && h.in_turn_started));
            let fate = self.started_fate();
            self.settle_started(fate, seen);
        }
        if let Some((event, _)) = staged {
            self.transmit(event);
        }
    }

    fn on_assistant_end(&mut self, message: &Value) {
        let outs = self.items.message_end(&self.redactor);
        self.emit_outs(outs);
        let Some(turn) = self.turn.as_mut() else {
            return;
        };
        let usage = &message["usage"];
        let used = HarnessUsage {
            input_tokens: usage["input"].as_u64().unwrap_or(0),
            output_tokens: usage["output"].as_u64().unwrap_or(0),
            cache_read_tokens: usage["cacheRead"].as_u64().unwrap_or(0),
            cache_write_tokens: usage["cacheWrite"].as_u64().unwrap_or(0),
            model_calls: 0,
        };
        turn.usage.input_tokens += used.input_tokens;
        turn.usage.output_tokens += used.output_tokens;
        turn.usage.cache_read_tokens += used.cache_read_tokens;
        turn.usage.cache_write_tokens += used.cache_write_tokens;
        turn.usage.model_calls += u64::from(crate::items::is_model_call(message, &used));
        turn.last_error = (message["stopReason"].as_str() == Some("error")).then(|| {
            message["errorMessage"]
                .as_str()
                .unwrap_or("model error")
                .to_owned()
        });
    }

    /// A user message was written to Pi's session: the oldest handed input
    /// with its text is consumed.
    fn on_user_message(&mut self, message: &Value) {
        let text = match &message["content"] {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter(|p| p["type"] == "text")
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join(""),
            _ => return,
        };
        let Some(i) = self.handed.iter().position(|h| !h.seen && h.sent == text) else {
            return;
        };
        if self.handed[i].started && !self.handed[i].in_turn_started {
            // Its fate is the `turn.started` still to come.
            self.handed[i].seen = true;
            return;
        }
        let held = self.handed.remove(i);
        let seq = held.input.seq;
        if held.in_turn_started {
            let fate = self.started_fate();
            self.settle_started(fate, vec![seq]);
        } else {
            let turn = self.turn.as_ref().map(|t| t.id);
            self.settle_with(turn, Outcome::Consumed { input_seq: seq });
        }
    }

    pub(super) fn on_settled(&mut self, aborted: bool) {
        // A wait at the end of the run that an abort ended lets Pi end the
        // run as if it had completed: it ended because of the abort.
        let aborted = aborted || std::mem::take(&mut self.hold_aborted);
        self.aborting = false;
        self.cancel_approvals();
        self.end_children("the turn ended");
        let outs = self.items.close_all(&self.redactor);
        self.emit_outs(outs);
        let by = self.run_abort.take();
        let fate = self.started_fate();
        let mut turn = self.turn.take();
        if let Some(turn) = turn.as_mut() {
            self.add_children_usage(turn);
        }
        self.publish_turn();
        // A recording the run did not stop is discarded with it, however the
        // run ended. After the turn is published as closed, so that no
        // recording starts in it once this discard has looked.
        let tools = self.tools.clone();
        tokio::spawn(async move { tools.run_ended().await });
        let Some(turn) = turn else {
            return;
        };
        let (status, error, aborted_by) = if aborted {
            (TurnStatus::Aborted, None, by)
        } else if let Some(error) = &turn.failure {
            (TurnStatus::Failed, Some(error.clone()), None)
        } else if let Some(message) = &turn.last_error {
            (TurnStatus::Failed, Some(model_error(message)), None)
        } else {
            (TurnStatus::Completed, None, None)
        };
        let data = EventData::TurnCompleted(TurnCompleted {
            status,
            error,
            aborted_by,
            usage: None,
            harness_usage: Some(turn.usage.clone()),
            duration_ms: turn.started.elapsed().as_millis() as u64,
        });
        self.emit(Some(turn.id), data);
        // Inputs that started this run and were never seen in the session
        // have their fate recorded by `turn.started`.
        let recorded: Vec<i64> = self
            .handed
            .iter()
            .filter(|h| h.in_turn_started)
            .map(|h| h.input.seq)
            .collect();
        self.handed.retain(|h| !h.in_turn_started);
        if !recorded.is_empty() {
            self.settle_started(fate, recorded);
        }
        // The end of every turn writes a capsule.
        self.changes += 1;
        self.ask_write(None, false);
    }

    fn on_pi_exit(&mut self, how: &str) {
        if self.is_claude() && self.on_planned_exit() {
            return;
        }
        tracing::warn!(%how, "the harness exited");
        self.pi = None;
        self.mcp.revoke();
        // A turn being carried on into this process ends with it.
        self.claude.switching = None;
        self.calls.set_main_pid(None);
        self.aborting = false;
        self.hold_aborted = false;
        // A wait the extension made ends with it, and gives nothing.
        self.tasks.set_gate(false, false);
        // The browser and a recording do not outlive the harness.
        let tools = self.tools.clone();
        tokio::spawn(async move { tools.stop().await });
        self.pi_ready = false;
        if let Some((_, Cmd::Prompt(input))) = self.in_flight.take() {
            self.waiting.insert(input.seq, input);
        }
        self.cmd_queue.clear();
        self.direct.clear();
        self.cancel_approvals();
        // Its subagents go with it.
        self.agents.end_all("the main agent's harness exited");
        if self.stopping {
            return;
        }
        self.end_children("the harness exited");
        let outs = self.items.close_all(&self.redactor);
        self.emit_outs(outs);
        let fate = self.started_fate();
        if let Some(mut turn) = self.turn.take() {
            self.add_children_usage(&mut turn);
            let data = EventData::TurnCompleted(TurnCompleted {
                status: TurnStatus::Failed,
                error: Some(ErrorInfo::new(
                    codes::HARNESS_CRASHED,
                    format!("the harness exited during the turn: {how}"),
                )),
                aborted_by: None,
                usage: None,
                harness_usage: Some(turn.usage.clone()),
                duration_ms: turn.started.elapsed().as_millis() as u64,
            });
            self.emit(Some(turn.id), data);
        }
        self.run_abort = None;
        self.pending_starts.clear();
        self.publish_turn();
        // Inputs Pi held and had not consumed go back, in order; those whose
        // fate `turn.started` recorded are settled.
        let mut recorded = Vec::new();
        for held in std::mem::take(&mut self.handed) {
            if held.in_turn_started {
                recorded.push(held.input.seq);
            } else {
                self.waiting.insert(held.input.seq, held.input);
            }
        }
        if !recorded.is_empty() {
            self.settle_started(fate, recorded);
        }
        // A turn the crash ended is a turn's end too.
        self.changes += 1;
        self.ask_write(None, false);
        if self.harness_blocked {
            // Stopped on purpose (the firewall is gone): not restarted.
            self.harness = HarnessStatus::Unavailable;
            return;
        }

        let now = Instant::now();
        self.crashes.push_back(now);
        while self
            .crashes
            .front()
            .is_some_and(|t| now.duration_since(*t) > self.timing.crash_window)
        {
            self.crashes.pop_front();
        }
        if self.crashes.len() >= self.timing.crash_limit {
            self.harness = HarnessStatus::Unavailable;
            self.harness_blocked = true;
            self.notice(
                NoticeLevel::Error,
                codes::HARNESS_UNAVAILABLE,
                &format!(
                    "The harness died {} times in five minutes and is not restarted; inputs are held. Last exit: {how}",
                    self.crashes.len()
                ),
            );
        } else {
            self.harness = HarnessStatus::Restarting;
            self.notice(
                NoticeLevel::Warning,
                codes::HARNESS_RESTARTED,
                &format!("The harness exited ({how}) and is being restarted on the same session"),
            );
            self.restart_at = Some(now + self.timing.restart_delay);
        }
    }
}

fn role(r: &Value) -> &str {
    r.pointer("/message/role").and_then(Value::as_str).unwrap_or("")
}

pub(super) fn first_line(s: &str) -> String {
    nanode_proto::text::cut_to_chars(s.lines().next().unwrap_or(""), 500).to_owned()
}

/// `turn.completed.error` for a run whose last model call failed, from
/// Pi's `errorMessage`: the codes the model proxy and a ChatGPT plan answer
/// with first, then the HTTP status. Pi's Anthropic errors start with the
/// status (`429 {…}`); its OpenAI ones name it as `… API error (429): …`, or
/// carry no status when the stream failed (`<code>: <message>`).
fn model_error(message: &str) -> ErrorInfo {
    let code = if message.contains(codes::MODEL_ACCOUNT_MISSING) {
        codes::MODEL_ACCOUNT_MISSING
    } else if USAGE_LIMIT_CODES.iter().any(|c| message.contains(c)) {
        codes::USAGE_LIMIT
    } else {
        match error_status(message) {
            Some("401") => codes::PROXY_UNAUTHORIZED,
            Some("402") => codes::BUDGET_EXCEEDED,
            Some("429") => codes::RATE_LIMITED,
            Some("529") => codes::OVERLOADED,
            _ => codes::MODEL_ERROR,
        }
    };
    ErrorInfo::new(code, nanode_proto::text::cut_to_chars(message, 1000))
}

/// The codes OpenAI answers with when a ChatGPT plan's usage limit (or a
/// workspace's limit for the user) is reached.
const USAGE_LIMIT_CODES: [&str; 2] = [
    "subscription_sharing_usage_limit_exceeded",
    "subscription_sharing_workplace_individual_usage_limit_exceeded",
];

/// The HTTP status in one of Pi's error messages: three digits at the
/// start, or in `(NNN):` after the provider's name.
fn error_status(message: &str) -> Option<&str> {
    let three = |s: &str| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit());
    if let Some(lead) = message.get(..3).filter(|s| three(s))
        && !message[3..].starts_with(|c: char| c.is_ascii_digit())
    {
        return Some(lead);
    }
    let start = message.find(" API error (")? + " API error (".len();
    let status = message.get(start..start + 3)?;
    (three(status) && message[start + 3..].starts_with("):")).then_some(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_errors_map_by_status() {
        assert_eq!(
            model_error("401 {\"type\":\"error\"}").code,
            codes::PROXY_UNAUTHORIZED.into()
        );
        assert_eq!(model_error("402 budget").code, codes::BUDGET_EXCEEDED.into());
        assert_eq!(model_error("429 slow down").code, codes::RATE_LIMITED.into());
        assert_eq!(model_error("529 {}").code, codes::OVERLOADED.into());
        assert_eq!(model_error("500 {}").code, codes::MODEL_ERROR.into());
        assert_eq!(model_error("Connection error.").code, codes::MODEL_ERROR.into());
        assert_eq!(
            model_error("nanode-openai API error (529): 529 overloaded").code,
            codes::OVERLOADED.into()
        );
        assert_eq!(
            model_error("nanode-openai API error (429): 429 slow").code,
            codes::RATE_LIMITED.into()
        );
        assert_eq!(model_error("4290 x").code, codes::MODEL_ERROR.into());
    }

    #[test]
    fn model_errors_name_a_missing_account_and_a_plan_limit() {
        let missing = "403 {\"type\":\"error\",\"error\":{\"type\":\"permission_error\",\
                       \"code\":\"model_account_missing\",\"message\":\"…\"}}";
        assert_eq!(model_error(missing).code, codes::MODEL_ACCOUNT_MISSING.into());
        let openai = "nanode-openai API error (403): 403 {\"error\":{\"code\":\"model_account_missing\"}}";
        assert_eq!(model_error(openai).code, codes::MODEL_ACCOUNT_MISSING.into());
        let limit = "nanode-openai API error (429): 429 {\"error\":{\"code\":\
                     \"subscription_sharing_usage_limit_exceeded\"}}";
        assert_eq!(model_error(limit).code, codes::USAGE_LIMIT.into());
        let mid_stream = "subscription_sharing_usage_limit_exceeded: You have hit your usage limit.";
        assert_eq!(model_error(mid_stream).code, codes::USAGE_LIMIT.into());
    }
}
