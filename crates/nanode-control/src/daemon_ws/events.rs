//! What a daemon reports: its events, taken one at a time in `n` order and
//! acknowledged once stored, and its `status`.

use std::time::Instant;

use nanode_proto::EventData;
use nanode_proto::common::DesktopInfo;
use nanode_proto::daemon::{ControlToDaemon, DaemonEvent, EventAck, HarnessStatus, Status, close};
use nanode_proto::events::{DaemonEventVerdict, check_daemon_event};
use serde_json::Value;

use super::{Close, Session, Sink, TOUCH_EVERY, send};
use crate::store::{Committed, DaemonAppend, NewEvent, StoreError, StoreResult};

/// Whether the thread's row alone says if the event may be appended
/// ([`crate::store::Store::append_in_open_turn`]): a type that the daemon may
/// write in the open turn, or without one, and that opens or ends no turn and
/// settles no input.
fn row_decides(event: &NewEvent, data: &EventData) -> bool {
    let reads_more = matches!(
        data,
        EventData::TurnStarted(_)
            | EventData::TurnCompleted(_)
            | EventData::InputConsumed(_)
            | EventData::InputCancelled(_)
    );
    let turn = event.turn_id;
    !reads_more && check_daemon_event(&event.event_type, turn, turn, |_| true) == DaemonEventVerdict::Append
}

/// An event's `data` as stored.
fn to_value(data: EventData) -> StoreResult<Value> {
    data.to_parts()
        .map(|(_, value)| value)
        .map_err(|e| StoreError::Corrupt(e.to_string()))
}

/// What a committed daemon event comes to.
enum Verdict {
    Ack(Option<i64>),
    Reject,
    Gone,
    /// The connection's generation is no longer the thread's.
    Stale,
}

impl Session {
    /// Record activity for the turn limits, at most every few seconds.
    pub(super) async fn touch_activity(&mut self) -> Result<(), Close> {
        let due = self.last_seen_write.is_none_or(|t| t.elapsed() >= TOUCH_EVERY);
        if due {
            self.last_seen_write = Some(Instant::now());
            self.core.store.touch_daemon_output(self.thread_id).await?;
            self.core
                .store
                .sandbox_seen(self.thread_id, self.generation)
                .await?;
        }
        Ok(())
    }

    pub(super) async fn on_status(&mut self, status: Status) -> Result<(), Close> {
        let core = self.core.clone();
        if let Some(jti) = self.unconfirmed_session.take() {
            // The daemon saved the new session token: the old one is revoked.
            core.store
                .session_confirmed(self.thread_id, self.generation, jti)
                .await?;
            if self.welcome_abort {
                core.store.clear_pending_abort(self.thread_id).await?;
                self.welcome_abort = false;
            }
        }
        // During a restore the daemon's mark is not yet the restored one.
        if !self.restoring && self.last_mark != Some(status.last_input_seq) {
            core.store
                .set_delivered_input_seq(self.thread_id, self.generation, status.last_input_seq)
                .await?;
            self.last_mark = Some(status.last_input_seq);
        }
        let before = core.hub.set_machine(
            self.thread_id,
            status.terminals.clone(),
            status.tasks.clone(),
            status.desktop.clone(),
        );
        if before.running && !status.desktop.running {
            core.revoke_live_views(self.thread_id, "desktop stopped");
        }
        if self.last_activity.is_some_and(|t| t != status.last_activity_at) {
            self.last_seen_write = None;
            self.touch_activity().await?;
        } else if self.last_seen_write.is_none_or(|t| t.elapsed() >= TOUCH_EVERY) {
            self.last_seen_write = Some(Instant::now());
            core.store.sandbox_seen(self.thread_id, self.generation).await?;
        }
        self.last_activity = Some(status.last_activity_at);
        self.harness_running = status.harness == HarnessStatus::Running;
        if !self.active && self.harness_running && !self.restoring && !self.hold {
            self.activate().await?;
        }
        Ok(())
    }

    pub(super) async fn on_event(&mut self, sink: &mut Sink, event: DaemonEvent) -> Result<(), Close> {
        if !self.events.take() {
            return Err(Close(close::RATE_LIMITED, "over the event rate"));
        }
        let n = event.n;
        if n <= self.acked {
            // A resend of an event already taken.
            let seq = self
                .core
                .store
                .seq_of_boot_n(self.thread_id, self.boot_id, n)
                .await?;
            return send(sink, &ControlToDaemon::EventAck(EventAck { n, seq })).await;
        }
        if n != self.acked + 1 {
            return Err(Close(close::PROTOCOL_VIOLATION, "event n out of order"));
        }
        let data = event
            .parse()
            .map_err(|_| Close(close::PROTOCOL_VIOLATION, "malformed event data"))?;
        let core = self.core.clone();
        let thread_id = self.thread_id;
        let turn_id = event.turn_id;
        let completes = matches!(data, EventData::TurnCompleted(_));
        let desktop = match &data {
            EventData::DesktopState(d) => Some(DesktopInfo {
                running: d.running,
                control: d.control.clone(),
            }),
            _ => None,
        };
        let terminal_closed = match &data {
            EventData::TerminalClosed(t) => Some((t.terminal_id.clone(), t.exit_code)),
            _ => None,
        };
        if completes && let Some(turn) = turn_id {
            // Usage comes from the ledger, once the turn's model calls are in.
            let waited = core
                .in_flight
                .wait_idle(thread_id, core.tunables.usage_wait)
                .await;
            if !waited {
                tracing::warn!(%thread_id, %turn, "model calls still in flight at turn end");
            }
        }
        let generation = self.generation;
        let mut event = NewEvent::daemon(self.boot_id, event);
        let outcome = core
            .commit(thread_id, move |store| async move {
                if row_decides(&event, &data) {
                    match store.append_in_open_turn(thread_id, generation, event).await? {
                        Ok(committed) => {
                            let seq = committed.events.first().map(|e| e.seq);
                            return Ok((Verdict::Ack(seq), committed));
                        }
                        // The checks below find out why.
                        Err(refused) => event = refused,
                    }
                }
                let Some(thread) = store.thread(thread_id).await? else {
                    return Ok((Verdict::Gone, Committed::none()));
                };
                // Under the lock: a connection whose generation was replaced
                // (or whose thread stopped) speaks for nothing any more,
                // even before it has handled its close.
                if thread.generation != generation || !thread.state().admits_daemon() {
                    return Ok((Verdict::Stale, Committed::none()));
                }
                let open = thread.open_turn_id;
                let in_log = match turn_id {
                    Some(t) if open != Some(t) => store.turn_in_log(thread_id, t).await?,
                    _ => false,
                };
                let verdict = check_daemon_event(&event.event_type, turn_id, open, |_| in_log);
                let mut closed = match verdict {
                    DaemonEventVerdict::Reject => return Ok((Verdict::Reject, Committed::none())),
                    DaemonEventVerdict::Drop => true,
                    DaemonEventVerdict::Append => false,
                };
                let mut serves_input = false;
                if !closed {
                    match data {
                        // A turn opens for an input still owed one. One that
                        // names none is refused, except one naming nothing at
                        // all while an input is owed: Pi may start a run for
                        // an input it held in its queue. Such a turn serves an
                        // input only once it takes one in (`input.consumed`).
                        EventData::TurnStarted(started) => {
                            if !store.owed_inputs(thread_id, &started.input_seqs).await?.is_empty() {
                                serves_input = true;
                            } else if !started.input_seqs.is_empty()
                                || store
                                    .owed_inputs_above(thread_id, thread.delivered_input_seq)
                                    .await?
                                    .is_empty()
                            {
                                tracing::warn!(%thread_id, seqs = ?started.input_seqs, "turn.started for no input owed a turn");
                                return Ok((Verdict::Reject, Committed::none()));
                            }
                        }
                        EventData::TurnCompleted(mut done) => {
                            if let Some(turn) = turn_id {
                                done.usage = Some(store.turn_usage(thread_id, turn).await?.to_turn_usage());
                                event.data = to_value(EventData::TurnCompleted(done))?;
                            }
                        }
                        // An input keeps its first outcome; a repeat is
                        // acknowledged and dropped (events.md, guarantee 12).
                        EventData::InputConsumed(c) => {
                            closed = !store
                                .inputs_with_outcome(thread_id, &[c.input_seq])
                                .await?
                                .is_empty();
                            serves_input = !closed
                                && turn_id.is_some()
                                && turn_id == open
                                && !store.owed_inputs(thread_id, &[c.input_seq]).await?.is_empty();
                        }
                        EventData::InputCancelled(mut c) => {
                            let done = store.inputs_with_outcome(thread_id, &c.input_seqs).await?;
                            if !done.is_empty() {
                                c.input_seqs.retain(|s| !done.contains(s));
                                closed = c.input_seqs.is_empty();
                                event.data = to_value(EventData::InputCancelled(c))?;
                            }
                        }
                        _ => {}
                    }
                }
                let appended = store
                    .append_daemon(thread_id, event, closed, serves_input)
                    .await?;
                match appended {
                    DaemonAppend::Appended(committed) => {
                        // The event itself; approvals it cancelled follow it.
                        let seq = committed.events.first().map(|e| e.seq);
                        Ok((Verdict::Ack(seq), committed))
                    }
                    DaemonAppend::Resent(seq) => Ok((Verdict::Ack(seq), Committed::none())),
                    DaemonAppend::Dropped => Ok((Verdict::Ack(None), Committed::none())),
                }
            })
            .await?;
        match outcome {
            Verdict::Ack(seq) => {
                self.acked = n;
                // Its channels end with the exit code.
                if let Some((terminal_id, exit_code)) = terminal_closed {
                    self.core
                        .terminals
                        .terminal_closed(self.thread_id, self.conn, &terminal_id, exit_code);
                }
                // The desktop's state as the event reports it, for
                // `caught_up`; a stopped desktop's live views are revoked.
                if let (Some(desktop), Some(_)) = (desktop, seq) {
                    let stopped = !desktop.running;
                    self.core.hub.set_desktop(self.thread_id, desktop);
                    if stopped {
                        self.core.revoke_live_views(self.thread_id, "desktop stopped");
                    }
                }
                send(sink, &ControlToDaemon::EventAck(EventAck { n, seq })).await
            }
            Verdict::Reject => Err(Close(close::PROTOCOL_VIOLATION, "event not allowed")),
            Verdict::Gone => Err(Close(close::NOT_RUNNING, "no such thread")),
            Verdict::Stale => Err(Close(close::STALE_GENERATION, "stale generation")),
        }
    }
}
