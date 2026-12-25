//! Inputs and aborts, and the commands that carry them to the harness, one at
//! a time (daemon-protocol.md, Inputs; harness-pi.md).

use std::collections::BTreeMap;

use nanode_proto::daemon::{Abort, InputKind};
use nanode_proto::{AbortReason, CancelReason, MessageMode};

use super::Core;
use super::commands::Cmd;

/// An input the daemon holds and has not handed to Pi.
#[derive(Clone, Debug)]
pub(super) struct Waiting {
    pub(super) seq: i64,
    pub(super) kind: InputKind,
    pub(super) mode: MessageMode,
    pub(super) text: String,
}

/// An input handed to the harness and not yet seen in its session.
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

/// The inputs the daemon holds, from their arrival to the event that records
/// their fate.
#[derive(Default)]
pub(super) struct Inputs {
    /// Not handed to the harness, by `seq`.
    waiting: BTreeMap<i64, Waiting>,
    /// Handed to it and not yet seen in its session, in that order.
    handed: Vec<Held>,
    /// Those it answered `started` for, for the next `turn.started`.
    starts: Vec<(i64, InputKind)>,
    /// Inputs at or below this are cancelled when they arrive.
    cancelled_through: Option<(i64, CancelReason)>,
}

impl Inputs {
    fn holds(&self, seq: i64) -> bool {
        self.waiting.contains_key(&seq) || self.handed.iter().any(|h| h.input.seq == seq)
    }

    /// Whether an input waits to be handed to the harness.
    pub(super) fn any_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Whether the harness holds an input not seen in its session.
    pub(super) fn any_handed(&self) -> bool {
        !self.handed.is_empty()
    }

    /// Whether one of those was queued, not started: it runs later in the
    /// same run.
    fn any_queued(&self) -> bool {
        self.handed.iter().any(|h| !h.started)
    }

    /// Whether the harness answered `started` and its run is still to open.
    pub(super) fn run_due(&self) -> bool {
        !self.starts.is_empty()
    }

    /// Keeps an input until the harness can be given it: one that arrived,
    /// or one the harness lost.
    pub(super) fn wait(&mut self, input: Waiting) {
        self.waiting.insert(input.seq, input);
    }

    /// Takes the lowest input that waits.
    pub(super) fn next(&mut self) -> Option<Waiting> {
        self.waiting.pop_first().map(|(_, input)| input)
    }

    /// Why an input that arrives now is cancelled at once, if it is.
    fn cancelled(&self, seq: i64) -> Option<CancelReason> {
        self.cancelled_through
            .as_ref()
            .filter(|(through, _)| seq <= *through)
            .map(|(_, reason)| reason.clone())
    }

    /// Cancels the inputs at or below `through` that wait, and those still
    /// to arrive. Returns the first.
    fn cancel_through(&mut self, through: i64, reason: &CancelReason) -> Vec<i64> {
        if self.cancelled_through.as_ref().is_none_or(|(t, _)| through >= *t) {
            self.cancelled_through = Some((through, reason.clone()));
        }
        let late: Vec<i64> = self.waiting.range(..=through).map(|(seq, _)| *seq).collect();
        for seq in &late {
            self.waiting.remove(seq);
        }
        late
    }

    /// The harness took `input`: it starts a run with it, or queued it.
    pub(super) fn hand(&mut self, input: Waiting, started: bool) {
        if started {
            self.starts.push((input.seq, input.kind.clone()));
        }
        self.handed.push(Held {
            sent: prompt_text(&input.text),
            input,
            started,
            in_turn_started: false,
            seen: false,
        });
    }

    /// The harness dropped these texts from its queue unread. Returns their
    /// inputs, in order.
    pub(super) fn unqueue<'a>(&mut self, texts: impl Iterator<Item = &'a str>) -> Vec<i64> {
        let mut seqs = Vec::new();
        for text in texts {
            if let Some(i) = self.handed.iter().position(|h| !h.started && h.sent == text) {
                seqs.push(self.handed.remove(i).input.seq);
            }
        }
        seqs.sort_unstable();
        seqs
    }

    /// The run opens: takes the inputs that started it, whose fate its
    /// `turn.started` records.
    pub(super) fn take_starts(&mut self) -> Vec<(i64, InputKind)> {
        let starts = std::mem::take(&mut self.starts);
        for held in &mut self.handed {
            if starts.iter().any(|(seq, _)| *seq == held.input.seq) {
                held.in_turn_started = true;
            }
        }
        starts
    }

    /// The harness wrote a user message to its session: takes the oldest
    /// input with its text. `None` when there is none, or when its fate is
    /// the `turn.started` still to come ([`Inputs::take_seen_starts`]).
    pub(super) fn seen(&mut self, text: &str) -> Option<Held> {
        let i = self.handed.iter().position(|h| !h.seen && h.sent == text)?;
        let held = &mut self.handed[i];
        if held.started && !held.in_turn_started {
            held.seen = true;
            return None;
        }
        Some(self.handed.remove(i))
    }

    /// Takes the inputs of `turn.started` seen before it was emitted.
    pub(super) fn take_seen_starts(&mut self) -> Vec<i64> {
        self.take_handed(|h| h.seen && h.in_turn_started)
    }

    /// The run is over: takes the inputs `turn.started` recorded that were
    /// never seen in the session.
    pub(super) fn take_recorded(&mut self) -> Vec<i64> {
        self.take_handed(|h| h.in_turn_started)
    }

    /// The harness is gone: what it held and had not consumed waits again,
    /// in order. Returns the inputs `turn.started` recorded.
    pub(super) fn harness_gone(&mut self) -> Vec<i64> {
        self.starts.clear();
        let recorded = self.take_recorded();
        for held in std::mem::take(&mut self.handed) {
            self.wait(held.input);
        }
        recorded
    }

    fn take_handed(&mut self, which: impl Fn(&Held) -> bool) -> Vec<i64> {
        let taken = self
            .handed
            .iter()
            .filter(|h| which(h))
            .map(|h| h.input.seq)
            .collect();
        self.handed.retain(|h| !which(h));
        taken
    }
}

impl Core {
    /// Whether the end of a run may be given the notices of ended
    /// background tasks (`notes.settle`): not while the run is being
    /// aborted, the harness is gone or the daemon stops; the notices then
    /// wait for the next run.
    pub(super) fn deliver_allowed(&self) -> bool {
        self.harness.running.is_some()
            && !self.stopping
            && !self.shutdown_requested
            && !self.harness.is_blocked()
            && !self.aborting
            && !self.link.offline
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
            && !self.inputs.any_queued()
            && !(self.is_claude() && self.inputs.any_waiting())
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
        if !self.run_open() && !self.commands.abort_left() {
            self.aborting = false;
            self.hold_aborted = false;
        }
    }

    pub(super) fn on_input(&mut self, input: Waiting) {
        if self.mark.knows(input.seq) || self.inputs.holds(input.seq) {
            return;
        }
        self.mark.open(input.seq);
        match self.inputs.cancelled(input.seq) {
            Some(reason) => self.cancel_inputs(vec![input.seq], reason),
            None => self.inputs.wait(input),
        }
    }

    pub(super) fn on_abort(&mut self, abort: &Abort) {
        let reason = CancelReason::from(abort.reason.clone());
        let late = self.inputs.cancel_through(abort.through_input_seq, &reason);
        self.cancel_inputs(late, reason.clone());
        self.abort_run(Some(abort.reason.clone()), reason);
    }

    /// Stops Pi's current run, if there is one: answers its open approval
    /// dialogs (a dialog left open keeps the run from stopping), clears
    /// its queues (cancelling what they held), then aborts.
    pub(super) fn abort_run(&mut self, by: Option<AbortReason>, reason: CancelReason) {
        let running = self.run_open();
        if running && self.harness.running.is_none() && self.is_claude() {
            if self.run_abort.is_none() {
                self.run_abort = by;
            }
            self.abort_claude_between();
            return;
        }
        if !running || self.harness.running.is_none() {
            return;
        }
        if self.run_abort.is_none() {
            self.run_abort = by;
        }
        self.end_hold_for_abort();
        self.cancel_approvals();
        // Its subagents end now; their tool calls then end with an error.
        self.agents.turn_ended();
        self.commands.queue(Cmd::ClearQueue(reason));
        self.commands.queue(Cmd::Abort);
    }

    /// The harness has a run, or was given a prompt that may start one.
    pub(super) fn run_open(&self) -> bool {
        self.turn.is_some() || self.inputs.run_due() || self.commands.prompt_in_flight()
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
        if !running || self.harness.running.is_none() {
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
                self.commands.sent_beside(id, cmd);
                self.on_records(records);
            }
        }
    }
}

/// The text Pi is given: a leading `/` gets a space before it, so Pi does
/// not run it as a command (verified against Pi 1.7.0).
pub(super) fn prompt_text(text: &str) -> String {
    if text.starts_with('/') {
        format!(" {text}")
    } else {
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(seq: i64) -> Waiting {
        Waiting {
            seq,
            kind: InputKind::Message,
            mode: MessageMode::Queue,
            text: format!("text {seq}"),
        }
    }

    #[test]
    fn what_a_dead_harness_held_waits_again_unless_its_turn_recorded_it() {
        let mut inputs = Inputs::default();
        for seq in [3, 1, 2] {
            inputs.wait(input(seq));
        }
        // The first starts the run, the others are queued in it.
        let first = inputs.next().expect("an input");
        assert_eq!(first.seq, 1);
        inputs.hand(first, true);
        for _ in 0..2 {
            let next = inputs.next().expect("an input");
            inputs.hand(next, false);
        }
        assert!(inputs.next().is_none() && inputs.run_due() && inputs.holds(3));
        // Seen before the turn it starts: its fate waits for that event.
        assert!(inputs.seen("text 1").is_none());
        assert!(inputs.take_seen_starts().is_empty());
        let started: Vec<i64> = inputs.take_starts().iter().map(|(seq, _)| *seq).collect();
        assert_eq!(started, [1]);
        assert!(!inputs.run_due());
        assert_eq!(inputs.seen("text 2").map(|h| h.input.seq), Some(2));

        assert_eq!(inputs.harness_gone(), [1]);
        assert!(!inputs.any_handed());
        assert_eq!(inputs.next().map(|i| i.seq), Some(3));
        assert!(inputs.next().is_none());
    }

    #[test]
    fn an_abort_cancels_what_waits_and_what_arrives_late() {
        let mut inputs = Inputs::default();
        for seq in [1, 2, 4] {
            inputs.wait(input(seq));
        }
        assert_eq!(inputs.cancel_through(3, &CancelReason::User), [1, 2]);
        assert_eq!(inputs.cancelled(3), Some(CancelReason::User));
        assert_eq!(inputs.cancelled(4), None);
        // An older abort that comes later takes nothing back.
        assert!(inputs.cancel_through(2, &CancelReason::Offline).is_empty());
        assert_eq!(inputs.cancelled(3), Some(CancelReason::User));
        assert_eq!(inputs.next().map(|i| i.seq), Some(4));
    }

    #[test]
    fn a_leading_slash_gets_a_space() {
        assert_eq!(prompt_text("/hello"), " /hello");
        assert_eq!(prompt_text("hello /x"), "hello /x");
    }
}
