//! Durable events on their way out, and the fates of inputs they carry
//! (events.md, guarantee 12): an event is staged in the outbox, the fate it
//! carries is saved in `state.json`, and only then is it sent.

use chrono::Utc;
use nanode_proto::CancelReason;
use nanode_proto::daemon::{DaemonEvent, DaemonToControl};
use nanode_proto::events::{EventData, InputCancelled, InputConsumed, Notice, NoticeLevel};
use uuid::Uuid;

use super::Core;
use crate::items::Out;
use crate::state::Outcome;

/// What became of the `turn.started` that records the fate of the inputs
/// that started the turn.
pub(super) enum StartedFate {
    /// Not acknowledged yet: the event with this tag carries the fates.
    Held(u64),
    /// The control plane took it.
    Taken,
    /// It was dropped unacknowledged (or never emitted): the fates must go
    /// out as `input.consumed`.
    Dropped,
}

impl Core {
    /// Emits an event: kept in the outbox and sent. Returns its outbox tag
    /// (`None` when it is not sent at all).
    pub(super) fn emit(&mut self, turn_id: Option<Uuid>, data: EventData) -> Option<u64> {
        let (event, tag) = self.stage(turn_id, data)?;
        self.transmit(event);
        Some(tag)
    }

    /// Puts an event in the outbox without sending it.
    pub(super) fn stage(&mut self, mut turn_id: Option<Uuid>, data: EventData) -> Option<(DaemonEvent, u64)> {
        if turn_id.is_some() && turn_id == self.closed_turn {
            // The control plane closed this turn: its events are not sent,
            // but an input's fate and a background task's start or end
            // still are, without the turn.
            if !matches!(
                data,
                EventData::InputConsumed(_) | EventData::TaskStarted(_) | EventData::TaskEnded(_)
            ) {
                return None;
            }
            turn_id = None;
        }
        let mut event = match DaemonEvent::new(0, Utc::now(), turn_id, &data) {
            Ok(event) => event,
            Err(e) => {
                tracing::error!(error = %e, "cannot encode an event");
                return None;
            }
        };
        event.data = self.redactor.json(&event.data);
        self.last_activity = Utc::now();
        Some(self.outbox.push(event))
    }

    /// Sends a staged event, when events may be sent.
    pub(super) fn transmit(&mut self, event: DaemonEvent) {
        if self.link_ready {
            self.send(DaemonToControl::Event(event));
        }
    }

    pub(super) fn emit_outs(&mut self, outs: Vec<Out>) {
        let Some(turn) = self.turn.as_ref().map(|t| t.id) else {
            return;
        };
        let visible = self.visible_turn().is_some();
        for out in outs {
            match out {
                Out::Event(data) => {
                    self.emit(Some(turn), data);
                }
                Out::Delta(delta) if visible && self.link_ready => self.send(DaemonToControl::Delta(delta)),
                Out::Delta(_) => {}
            }
        }
    }

    pub(super) fn notice(&mut self, level: NoticeLevel, code: &str, message: &str) {
        let message = nanode_proto::text::cut_to_bytes(message, 4096).to_owned();
        let turn = self.visible_turn();
        self.emit(
            turn,
            EventData::Notice(Notice {
                level,
                code: code.into(),
                message,
            }),
        );
    }

    /// Records inputs as settled in `state.json`, with the fates that are
    /// not yet acknowledged, before an event that says so is sent.
    fn settle(&mut self, seqs: &[i64], outcomes: Vec<(u64, Outcome)>) {
        note_unsaved(self.mark.settle(seqs, outcomes));
    }

    /// Settles the inputs `outcome` names and emits the event that carries
    /// it: staged first, saved with the mark, then sent.
    pub(super) fn settle_with(&mut self, turn_id: Option<Uuid>, outcome: Outcome) {
        let seqs = match &outcome {
            Outcome::Consumed { input_seq } => vec![*input_seq],
            Outcome::Cancelled { input_seqs, .. } => input_seqs.clone(),
        };
        let staged = self.stage(turn_id, outcome_event(&outcome));
        let kept = staged
            .as_ref()
            .map(|(_, tag)| vec![(*tag, outcome)])
            .unwrap_or_default();
        self.settle(&seqs, kept);
        if let Some((event, _)) = staged {
            self.transmit(event);
        }
    }

    /// What became of the open turn's `turn.started`.
    pub(super) fn started_fate(&self) -> StartedFate {
        match &self.turn {
            Some(turn) if !turn.started_dropped => match turn.started_tag {
                Some(tag) if self.outbox.holds(tag) => StartedFate::Held(tag),
                Some(_) => StartedFate::Taken,
                None => StartedFate::Dropped,
            },
            _ => StartedFate::Dropped,
        }
    }

    /// Settles inputs whose fate `turn.started` recorded.
    pub(super) fn settle_started(&mut self, fate: StartedFate, seqs: Vec<i64>) {
        if seqs.is_empty() {
            return;
        }
        match fate {
            StartedFate::Held(tag) => {
                let outcomes = seqs
                    .iter()
                    .map(|&input_seq| (tag, Outcome::Consumed { input_seq }))
                    .collect();
                self.settle(&seqs, outcomes);
            }
            StartedFate::Taken => self.settle(&seqs, Vec::new()),
            StartedFate::Dropped => {
                for input_seq in seqs {
                    self.settle_with(None, Outcome::Consumed { input_seq });
                }
            }
        }
    }

    /// The control plane took the events with these tags.
    pub(super) fn acknowledge(&mut self, tags: &[u64]) {
        if tags.is_empty() {
            return;
        }
        note_unsaved(self.mark.acknowledge(tags));
    }

    /// Sends again, without a turn, the kept fates whose events are gone
    /// (tags in `gone`) or were never sent by this daemon (read at start).
    pub(super) fn resend_fates(&mut self, gone: &[u64]) {
        for (index, outcome) in self.mark.unsent(gone) {
            if let Some((event, tag)) = self.stage(None, outcome_event(&outcome)) {
                self.mark.resent(index, tag);
                self.transmit(event);
            }
        }
    }

    pub(super) fn cancel_inputs(&mut self, seqs: Vec<i64>, reason: CancelReason) {
        if seqs.is_empty() {
            return;
        }
        self.settle_with(
            None,
            Outcome::Cancelled {
                input_seqs: seqs,
                reason,
            },
        );
    }
}

/// Logs a write of `state.json` that failed: the daemon goes on with what it
/// holds in memory.
pub(super) fn note_unsaved(written: std::io::Result<()>) {
    if let Err(e) = written {
        tracing::error!(error = %e, "cannot write state.json");
    }
}

/// The event that carries an input's fate.
fn outcome_event(outcome: &Outcome) -> EventData {
    match outcome {
        Outcome::Consumed { input_seq } => EventData::InputConsumed(InputConsumed {
            input_seq: *input_seq,
        }),
        Outcome::Cancelled { input_seqs, reason } => EventData::InputCancelled(InputCancelled {
            input_seqs: input_seqs.clone(),
            reason: reason.clone(),
        }),
    }
}
