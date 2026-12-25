//! The commands the core gives the harness, one at a time, and what their
//! answers mean (harness-pi.md, Commands).

use std::collections::VecDeque;

use nanode_proto::daemon::HarnessStatus;
use nanode_proto::events::NoticeLevel;
use nanode_proto::{CancelReason, MessageMode, codes};
use serde_json::{Value, json};

use super::Core;
use super::inputs::{Waiting, prompt_text};
use crate::harness::Running;
use crate::state::Outcome;

/// A command to the harness that expects a response.
#[derive(Debug)]
pub(super) enum Cmd {
    GetState,
    /// Pi's `set_model`, to the thread's model (harness-pi.md, Changing model).
    SetModel(String),
    Prompt(Waiting),
    ClearQueue(CancelReason),
    Abort,
}

/// The commands to come, the one sent, and those sent beside it.
#[derive(Default)]
pub(super) struct Commands {
    queue: VecDeque<Cmd>,
    /// Written and not answered: the next one waits for its answer.
    in_flight: Option<(String, Cmd)>,
    /// Written outside that order (a full outbox's abort).
    beside: Vec<(String, Cmd)>,
    /// Counts the ids.
    last_id: u64,
}

impl Commands {
    pub(super) fn queue(&mut self, cmd: Cmd) {
        self.queue.push_back(cmd);
    }

    /// Queues `cmd` before all others.
    pub(super) fn queue_first(&mut self, cmd: Cmd) {
        self.queue.push_front(cmd);
    }

    fn next(&mut self) -> Option<Cmd> {
        self.queue.pop_front()
    }

    fn new_id(&mut self) -> String {
        self.last_id += 1;
        format!("c{}", self.last_id)
    }

    fn sent(&mut self, id: String, cmd: Cmd) {
        self.in_flight = Some((id, cmd));
    }

    pub(super) fn sent_beside(&mut self, id: String, cmd: Cmd) {
        self.beside.push((id, cmd));
    }

    /// Whether the last command is still to be answered.
    fn unanswered(&self) -> bool {
        self.in_flight.is_some()
    }

    fn none_beside(&self) -> bool {
        self.beside.is_empty()
    }

    pub(super) fn prompt_in_flight(&self) -> bool {
        matches!(self.in_flight, Some((_, Cmd::Prompt(_))))
    }

    /// Whether an abort is still to be written or answered.
    pub(super) fn abort_left(&self) -> bool {
        let sent = self.in_flight.iter().chain(&self.beside).map(|(_, cmd)| cmd);
        self.queue.iter().chain(sent).any(|cmd| matches!(cmd, Cmd::Abort))
    }

    /// The command that the answer with this id is to.
    fn answered(&mut self, id: Option<&str>) -> Option<Cmd> {
        if let Some(i) = self.beside.iter().position(|(sent, _)| Some(sent.as_str()) == id) {
            return Some(self.beside.remove(i).1);
        }
        let Some((expected, cmd)) = self.in_flight.take() else {
            tracing::debug!(?id, "a response with no command in flight");
            return None;
        };
        if id != Some(expected.as_str()) {
            tracing::warn!(?id, %expected, "a response to another command; ignored");
            self.in_flight = Some((expected, cmd));
            return None;
        }
        Some(cmd)
    }

    /// The harness is gone, and its commands with it. Returns the input of a
    /// prompt it had not answered.
    pub(super) fn harness_gone(&mut self) -> Option<Waiting> {
        self.queue.clear();
        self.beside.clear();
        match self.in_flight.take() {
            Some((_, Cmd::Prompt(input))) => Some(input),
            _ => None,
        }
    }
}

impl Core {
    /// The model Pi should be given with `set_model` before the next
    /// input: the thread's, when Pi runs another and is idle, holding no
    /// run and no input, so nothing already sent changes model.
    pub(super) fn model_due(&self) -> Option<String> {
        let wanted = &self.config.as_ref()?.model;
        let due = self.harness.model.as_ref() != Some(wanted)
            && self.harness.refused_model.as_ref() != Some(wanted)
            && self.commands.none_beside()
            && self.turn.is_none()
            && !self.inputs.run_due()
            && !self.inputs.any_handed();
        due.then(|| wanted.clone())
    }

    /// Sends the harness its next command: queued commands first, then the lowest
    /// waiting input as a `prompt`. One command at a time.
    pub(super) fn pump(&mut self) {
        if self.commands.unanswered() || self.harness.running.is_none() {
            return;
        }
        let cmd = match self.commands.next() {
            Some(cmd) => cmd,
            None => {
                // An agent that cannot report may not start new work, nor
                // one that is shutting down.
                if !self.harness.ready
                    || self.link.offline
                    || self.outbox.is_full()
                    || self.shutdown_requested
                {
                    return;
                }
                if self.is_claude() {
                    // Claude Code changes model and credential by a restart,
                    // between runs (harness-claude-code.md, Credentials).
                    if !self.inputs.any_waiting() || self.claude_holds_run() {
                        return;
                    }
                    let Some(input) = self.inputs.next() else {
                        return;
                    };
                    Cmd::Prompt(input)
                } else {
                    match self.model_due() {
                        Some(model) if self.inputs.any_waiting() => Cmd::SetModel(model),
                        _ => {
                            let Some(input) = self.inputs.next() else {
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
            self.commands.sent(id, cmd);
            self.on_records(records);
        }
    }

    /// Writes a command to the harness with a new id. Returns the id, and
    /// the records the harness answered with at once.
    pub(super) fn write_cmd(&mut self, cmd: &Cmd) -> Option<(String, Vec<Value>)> {
        self.harness.running.as_ref()?;
        let id = self.commands.new_id();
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
                if self.is_claude() && !self.harness.running.as_ref().is_some_and(Running::claude_busy) {
                    let notes = self.claude_start_notes();
                    if !notes.is_empty() {
                        body["notes"] = Value::String(notes);
                    }
                }
                body
            }
        };
        let records = self.harness.running.as_mut()?.send(&body);
        Some((id, records))
    }

    pub(super) fn on_answer(&mut self, r: &Value) {
        if let Some(cmd) = self.commands.answered(r.get("id").and_then(Value::as_str)) {
            self.on_cmd_response(cmd, r);
        }
    }

    fn on_cmd_response(&mut self, cmd: Cmd, r: &Value) {
        let success = r.get("success").and_then(Value::as_bool).unwrap_or(false);
        match cmd {
            Cmd::GetState => {
                if success {
                    self.harness.ready = true;
                    self.harness.status = HarnessStatus::Running;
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
                    tracing::info!(from = ?self.harness.model, to = %model, "the harness runs on the thread's new model");
                    self.harness.model = Some(model);
                } else {
                    let error = r
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("no reason given");
                    let message =
                        format!("Pi could not switch to {model} ({error}); it runs on the model it had");
                    tracing::error!(%message);
                    self.notice(NoticeLevel::Error, codes::MODEL_UNCHANGED, &message);
                    self.harness.refused_model = Some(model);
                }
            }
            Cmd::Prompt(input) => self.on_prompt_response(input, r, success),
            Cmd::ClearQueue(reason) => {
                let removed = ["steering", "followUp"]
                    .into_iter()
                    .filter_map(|list| r["data"][list].as_array())
                    .flatten()
                    .filter_map(Value::as_str);
                let seqs = self.inputs.unqueue(removed);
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
        match disposition {
            "started" => self.inputs.hand(input, true),
            "handled" => {
                self.settle_with(None, Outcome::Consumed { input_seq: seq });
                self.notice(
                    NoticeLevel::Info,
                    codes::INPUT_HANDLED,
                    &format!("The harness handled input {seq} without starting a turn"),
                );
            }
            _ => self.inputs.hand(input, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use nanode_proto::daemon::InputKind;

    use super::*;

    #[test]
    fn an_abort_is_left_until_it_is_written_and_answered() {
        // A prompt handled or refused without a run, its abort answered.
        let mut commands = Commands::default();
        assert!(!commands.abort_left());
        commands.sent("1".to_owned(), Cmd::GetState);
        assert!(!commands.abort_left());
        assert!(commands.answered(Some("1")).is_some());
        // The abort still to write, or unanswered.
        commands.queue(Cmd::ClearQueue(CancelReason::User));
        commands.queue(Cmd::Abort);
        assert!(commands.abort_left());
        commands.next();
        let abort = commands.next().expect("the abort");
        assert!(!commands.abort_left());
        commands.sent("2".to_owned(), abort);
        assert!(commands.abort_left());
        assert!(matches!(commands.answered(Some("2")), Some(Cmd::Abort)));
        assert!(!commands.abort_left());
        // One written beside the command in flight.
        commands.sent_beside("3".to_owned(), Cmd::Abort);
        assert!(commands.abort_left());
        assert!(matches!(commands.answered(Some("3")), Some(Cmd::Abort)));
        assert!(!commands.abort_left());
    }

    #[test]
    fn only_the_answer_to_the_command_in_flight_is_taken() {
        let mut commands = Commands::default();
        assert!(commands.answered(Some("1")).is_none());
        commands.sent("1".to_owned(), Cmd::GetState);
        assert!(commands.answered(Some("9")).is_none() && commands.answered(None).is_none());
        assert!(commands.unanswered());
        assert!(matches!(commands.answered(Some("1")), Some(Cmd::GetState)));
        assert!(!commands.unanswered());
    }

    #[test]
    fn a_dead_harness_gives_back_the_prompt_it_did_not_answer() {
        let mut commands = Commands::default();
        let input = Waiting {
            seq: 7,
            kind: InputKind::Message,
            mode: MessageMode::Queue,
            text: "hello".to_owned(),
        };
        commands.sent("1".to_owned(), Cmd::Prompt(input));
        commands.queue(Cmd::Abort);
        commands.sent_beside("2".to_owned(), Cmd::Abort);
        assert!(commands.prompt_in_flight());
        assert_eq!(commands.harness_gone().map(|input| input.seq), Some(7));
        assert!(!commands.prompt_in_flight() && !commands.abort_left());
        assert!(commands.harness_gone().is_none());
    }
}
