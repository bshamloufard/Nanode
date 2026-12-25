//! Inputs and aborts, and the commands that carry them to the harness, one at
//! a time (daemon-protocol.md, Inputs; harness-pi.md).

use std::collections::VecDeque;

use nanode_proto::daemon::{Abort, HarnessStatus, InputKind};
use nanode_proto::events::NoticeLevel;
use nanode_proto::{AbortReason, CancelReason, MessageMode, codes};
use serde_json::{Value, json};

use super::Core;
use crate::harness::Running;
use crate::state::Outcome;

/// An input the daemon holds and has not handed to Pi.
#[derive(Clone, Debug)]
pub(super) struct Waiting {
    pub(super) seq: i64,
    pub(super) kind: InputKind,
    pub(super) mode: MessageMode,
    pub(super) text: String,
}

/// An input handed to Pi and not yet seen in its session.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub(super) input: Waiting,
    /// The text Pi was given (with a space before a leading `/`).
    pub(super) sent: String,
    /// Pi answered `started` (else `queued`).
    pub(super) started: bool,
    /// Its `turn.started` was emitted.
    pub(super) in_turn_started: bool,
    /// Pi wrote it to the session before its `turn.started` was emitted:
    /// settled when that is.
    pub(super) seen: bool,
}

/// A command to Pi that expects a response.
#[derive(Debug)]
pub(super) enum Cmd {
    GetState,
    /// Pi's `set_model`, to the thread's model (harness-pi.md, Changing model).
    SetModel(String),
    Prompt(Waiting),
    ClearQueue(CancelReason),
    Abort,
}

impl Core {
    /// Whether the end of a run may be given the notices of ended
    /// background tasks (`notes.settle`): not while the run is being
    /// aborted, the harness is gone or the daemon stops; the notices then
    /// wait for the next run.
    pub(super) fn deliver_allowed(&self) -> bool {
        self.pi.is_some()
            && !self.stopping
            && !self.shutdown_requested
            && !self.harness_blocked
            && !self.aborting
            && !self.offline_aborted
            && !self.full_aborted
    }

    /// Whether a run may wait at its end for the background tasks it
    /// started (`notes.settle`): not once anything would have it end, or
    /// would have to run in it. An input Pi queued (`queued`) runs in the
    /// same run once the wait ends; an abort, a harness that is gone or a
    /// daemon that stops end the run.
    pub(super) fn hold_allowed(&self) -> bool {
        // Under Claude Code an input that waits is not handed while the
        // run waits (`claude_holds_run`): it ends the wait and runs next.
        self.deliver_allowed()
            && !self.handed.iter().any(|h| !h.started)
            && !(self.is_claude() && !self.waiting.is_empty())
    }

    /// Before an abort reaches Pi: a wait at the end of the run ends first
    /// (Pi's abort waits for it), and the run that ends next is reported
    /// aborted when it was such a wait. The tasks running then keep no
    /// later run open: the user stopped the run that waited for them.
    fn end_hold_for_abort(&mut self) {
        self.aborting = true;
        if self.tasks.holding() {
            self.hold_aborted = true;
        }
        self.tasks.stop_holding();
        self.tasks.set_gate(false, false);
    }

    /// An abort for a run that is over, or never started (its prompt was
    /// refused or handled without a run), is forgotten once nothing runs
    /// and no abort is left to write: the next run may be told and wait.
    pub(super) fn end_abort_if_idle(&mut self) {
        if !self.aborting && !self.hold_aborted {
            return;
        }
        let running = self.turn.is_some() || !self.pending_starts.is_empty();
        if abort_over(running, &self.in_flight, &self.cmd_queue, &self.direct) {
            self.aborting = false;
            self.hold_aborted = false;
        }
    }

    pub(super) fn on_input(&mut self, input: Waiting) {
        if self.mark.knows(input.seq)
            || self.waiting.contains_key(&input.seq)
            || self.handed.iter().any(|h| h.input.seq == input.seq)
        {
            return;
        }
        self.mark.open(input.seq);
        if let Some((through, reason)) = &self.abort_through
            && input.seq <= *through
        {
            let reason = reason.clone();
            self.cancel_inputs(vec![input.seq], reason);
            return;
        }
        self.waiting.insert(input.seq, input);
    }

    pub(super) fn on_abort(&mut self, abort: &Abort) {
        let reason = CancelReason::from(abort.reason.clone());
        if self
            .abort_through
            .as_ref()
            .is_none_or(|(t, _)| abort.through_input_seq >= *t)
        {
            self.abort_through = Some((abort.through_input_seq, reason.clone()));
        }
        let late: Vec<i64> = self
            .waiting
            .range(..=abort.through_input_seq)
            .map(|(seq, _)| *seq)
            .collect();
        for seq in &late {
            self.waiting.remove(seq);
        }
        self.cancel_inputs(late, reason.clone());
        self.abort_run(Some(abort.reason.clone()), reason);
    }

    /// Stops Pi's current run, if there is one: answers its open approval
    /// dialogs (a dialog left open keeps the run from stopping), clears
    /// its queues (cancelling what they held), then aborts.
    pub(super) fn abort_run(&mut self, by: Option<AbortReason>, reason: CancelReason) {
        let running = self.run_open();
        if running && self.pi.is_none() && self.is_claude() {
            if self.run_abort.is_none() {
                self.run_abort = by;
            }
            self.abort_claude_between();
            return;
        }
        if !running || self.pi.is_none() {
            return;
        }
        if self.run_abort.is_none() {
            self.run_abort = by;
        }
        self.end_hold_for_abort();
        self.cancel_approvals();
        // Its subagents end now; their tool calls then end with an error.
        self.agents.turn_ended();
        self.cmd_queue.push_back(Cmd::ClearQueue(reason));
        self.cmd_queue.push_back(Cmd::Abort);
    }

    /// The harness has a run, or was given a prompt that may start one.
    fn run_open(&self) -> bool {
        self.turn.is_some() || !self.pending_starts.is_empty() || self.prompt_in_flight()
    }

    pub(super) fn prompt_in_flight(&self) -> bool {
        matches!(self.in_flight, Some((_, Cmd::Prompt(_))))
    }

    /// The model Pi should be given with `set_model` before the next
    /// input: the thread's, when Pi runs another and is idle, holding no
    /// run and no input, so nothing already sent changes model.
    pub(super) fn model_due(&self) -> Option<String> {
        let wanted = &self.config.as_ref()?.model;
        let due = self.pi_model.as_ref() != Some(wanted)
            && self.model_failed.as_ref() != Some(wanted)
            && self.direct.is_empty()
            && self.turn.is_none()
            && self.pending_starts.is_empty()
            && self.handed.is_empty();
        due.then(|| wanted.clone())
    }

    /// Sends Pi its next command: queued commands first, then the lowest
    /// waiting input as a `prompt`. One command at a time.
    pub(super) fn pump(&mut self) {
        if self.in_flight.is_some() {
            return;
        }
        if self.pi.is_none() {
            return;
        }
        let cmd = match self.cmd_queue.pop_front() {
            Some(cmd) => cmd,
            None => {
                // An agent that cannot report may not start new work, nor
                // one that is shutting down.
                if !self.pi_ready || self.offline_aborted || self.outbox.is_full() || self.shutdown_requested
                {
                    return;
                }
                if self.is_claude() {
                    // Claude Code changes model and credential by a restart,
                    // between runs (harness-claude-code.md, Credentials).
                    if self.waiting.is_empty() || self.claude_holds_run() {
                        return;
                    }
                    let Some((_, input)) = self.waiting.pop_first() else {
                        return;
                    };
                    Cmd::Prompt(input)
                } else {
                    match self.model_due() {
                        Some(model) if !self.waiting.is_empty() => Cmd::SetModel(model),
                        _ => {
                            let Some((_, input)) = self.waiting.pop_first() else {
                                return;
                            };
                            Cmd::Prompt(input)
                        }
                    }
                }
            }
        };
        if matches!(cmd, Cmd::Prompt(_)) && self.turn.is_none() {
            // Before Pi can read the prompt: its first model call follows
            // `agent_start` closely and may reach the forwarder before the
            // core reads `agent_start`. The call then waits for the turn.
            self.target.send_if_modified(|t| {
                let changed = !t.turn_expected;
                t.turn_expected = true;
                changed
            });
        }
        if let Some((id, records)) = self.write_cmd(&cmd) {
            self.in_flight = Some((id, cmd));
            self.on_records(records);
        }
    }

    /// Writes a command to the harness with a new id. Returns the id, and
    /// the records the harness answered with at once.
    fn write_cmd(&mut self, cmd: &Cmd) -> Option<(String, Vec<Value>)> {
        self.pi.as_ref()?;
        self.next_cmd += 1;
        let id = format!("c{}", self.next_cmd);
        let body = match cmd {
            Cmd::GetState => json!({"type": "get_state", "id": id}),
            Cmd::SetModel(model) => json!({
                "type": "set_model",
                "id": id,
                "provider": self.pi_provider(model),
                "modelId": model,
            }),
            Cmd::ClearQueue(_) => json!({"type": "clear_queue", "id": id}),
            Cmd::Abort => json!({"type": "abort", "id": id}),
            Cmd::Prompt(input) => {
                let mut body = json!({
                    "type": "prompt",
                    "id": id,
                    "message": prompt_text(&input.text),
                    "streamingBehavior": match input.mode {
                        MessageMode::Steer => "steer",
                        _ => "followUp",
                    },
                });
                // A prompt that starts a Claude Code run carries what Pi's
                // extension adds at `before_agent_start`.
                if self.is_claude() && !self.pi.as_ref().is_some_and(Running::claude_busy) {
                    let notes = self.claude_start_notes();
                    if !notes.is_empty() {
                        body["notes"] = Value::String(notes);
                    }
                }
                body
            }
        };
        let records = self.pi.as_mut()?.send(&body);
        Some((id, records))
    }

    pub(super) fn on_pi_response(&mut self, r: &Value) {
        let id = r.get("id").and_then(Value::as_str);
        if let Some(i) = self.direct.iter().position(|(d, _)| Some(d.as_str()) == id) {
            let (_, cmd) = self.direct.remove(i);
            self.on_cmd_response(cmd, r);
            return;
        }
        let Some((expected, cmd)) = self.in_flight.take() else {
            tracing::debug!(?id, "a response with no command in flight");
            return;
        };
        if id != Some(expected.as_str()) {
            tracing::warn!(?id, %expected, "a response to another command; ignored");
            self.in_flight = Some((expected, cmd));
            return;
        }
        self.on_cmd_response(cmd, r);
    }

    fn on_cmd_response(&mut self, cmd: Cmd, r: &Value) {
        let success = r.get("success").and_then(Value::as_bool).unwrap_or(false);
        match cmd {
            Cmd::GetState => {
                if success {
                    self.pi_ready = true;
                    self.harness = HarnessStatus::Running;
                    tracing::info!("the harness is running");
                    if self.is_claude() {
                        self.on_claude_ready();
                    }
                } else {
                    tracing::warn!("get_state failed");
                }
            }
            Cmd::SetModel(model) => {
                if success {
                    tracing::info!(from = ?self.pi_model, to = %model, "the harness runs on the thread's new model");
                    self.pi_model = Some(model);
                } else {
                    let error = r
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("no reason given");
                    let message =
                        format!("Pi could not switch to {model} ({error}); it runs on the model it had");
                    tracing::error!(%message);
                    self.notice(NoticeLevel::Error, codes::MODEL_UNCHANGED, &message);
                    self.model_failed = Some(model);
                }
            }
            Cmd::Prompt(input) => self.on_prompt_response(input, r, success),
            Cmd::ClearQueue(reason) => {
                let mut removed: Vec<String> = Vec::new();
                for list in ["steering", "followUp"] {
                    if let Some(texts) = r.pointer(&format!("/data/{list}")).and_then(Value::as_array) {
                        removed.extend(texts.iter().filter_map(Value::as_str).map(str::to_owned));
                    }
                }
                let mut seqs = Vec::new();
                for text in removed {
                    if let Some(i) = self.handed.iter().position(|h| !h.started && h.sent == text) {
                        seqs.push(self.handed.remove(i).input.seq);
                    }
                }
                seqs.sort_unstable();
                self.cancel_inputs(seqs, reason);
            }
            Cmd::Abort => {}
        }
    }

    fn on_prompt_response(&mut self, input: Waiting, r: &Value, success: bool) {
        let disposition = r
            .pointer("/data/disposition")
            .and_then(Value::as_str)
            .unwrap_or("");
        let seq = input.seq;
        if !success {
            let error = r
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("refused")
                .to_owned();
            self.cancel_inputs(vec![seq], CancelReason::Refused);
            self.notice(
                NoticeLevel::Warning,
                codes::INPUT_REFUSED,
                &format!("The harness refused input {seq}: {error}"),
            );
            return;
        }
        let sent = prompt_text(&input.text);
        match disposition {
            "started" => {
                self.pending_starts.push((seq, input.kind.clone()));
                self.handed.push(Held {
                    input,
                    sent,
                    started: true,
                    in_turn_started: false,
                    seen: false,
                });
            }
            "handled" => {
                self.settle_with(None, Outcome::Consumed { input_seq: seq });
                self.notice(
                    NoticeLevel::Info,
                    codes::INPUT_HANDLED,
                    &format!("The harness handled input {seq} without starting a turn"),
                );
            }
            _ => self.handed.push(Held {
                input,
                sent,
                started: false,
                in_turn_started: false,
                seen: false,
            }),
        }
    }

    /// A full outbox aborts the run at once (daemon-protocol.md, Liveness).
    /// Until it has room, Pi's output is not read, so Pi stalls, and no new
    /// input is prompted; the abort reaches Pi when the control plane takes
    /// events again.
    pub(super) fn check_outbox(&mut self) {
        if !self.outbox.is_full() {
            self.full_aborted = false;
            return;
        }
        if self.full_aborted {
            return;
        }
        self.full_aborted = true;
        let running = self.run_open();
        if !running || self.pi.is_none() {
            return;
        }
        tracing::warn!("the outbox is full; aborting the run");
        if self.run_abort.is_none() {
            self.run_abort = Some(AbortReason::Offline);
        }
        self.end_hold_for_abort();
        self.cancel_approvals();
        self.agents.turn_ended();
        // Written now, beside whatever command is in flight: its response
        // is not read until the outbox has room.
        for cmd in [Cmd::ClearQueue(CancelReason::Offline), Cmd::Abort] {
            if let Some((id, records)) = self.write_cmd(&cmd) {
                self.direct.push((id, cmd));
                self.on_records(records);
            }
        }
    }
}

/// The text Pi is given: a leading `/` gets a space before it, so Pi does
/// not run it as a command (verified against Pi 1.7.0).
fn prompt_text(text: &str) -> String {
    if text.starts_with('/') {
        format!(" {text}")
    } else {
        text.to_owned()
    }
}

/// Whether an abort is over: no run is open or about to open (`running`:
/// a turn, or a prompt answered `started`), no prompt is in flight, and no
/// `abort` is left to write or to be answered.
fn abort_over(
    running: bool,
    in_flight: &Option<(String, Cmd)>,
    queue: &VecDeque<Cmd>,
    direct: &[(String, Cmd)],
) -> bool {
    let busy = matches!(in_flight, Some((_, Cmd::Prompt(_) | Cmd::Abort)));
    let abort_left =
        queue.iter().any(|c| matches!(c, Cmd::Abort)) || direct.iter().any(|(_, c)| matches!(c, Cmd::Abort));
    !running && !busy && !abort_left
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_abort_is_over_once_nothing_runs_and_no_abort_is_left() {
        let none: Option<(String, Cmd)> = None;
        let queue = VecDeque::new();
        // A prompt handled or refused without a run, its abort answered.
        assert!(abort_over(false, &none, &queue, &[]));
        assert!(abort_over(
            false,
            &Some(("1".to_owned(), Cmd::GetState)),
            &queue,
            &[]
        ));
        // A run open or about to open.
        assert!(!abort_over(true, &none, &queue, &[]));
        // The abort still to write, or unanswered.
        let queued: VecDeque<Cmd> = [Cmd::ClearQueue(CancelReason::User), Cmd::Abort].into();
        assert!(!abort_over(false, &none, &queued, &[]));
        assert!(!abort_over(
            false,
            &Some(("2".to_owned(), Cmd::Abort)),
            &queue,
            &[]
        ));
        assert!(!abort_over(false, &none, &queue, &[("3".to_owned(), Cmd::Abort)]));
    }

    #[test]
    fn a_leading_slash_gets_a_space() {
        assert_eq!(prompt_text("/hello"), " /hello");
        assert_eq!(prompt_text("hello /x"), "hello /x");
    }
}
