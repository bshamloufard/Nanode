//! Starting a thread, and `nanode run`: following it until the turn its
//! first message started ends.

use std::ops::ControlFlow;
use std::process::ExitCode;

use anyhow::{Context as _, bail};
use nanode_proto::client::{CreateThread, NewMessage};
use nanode_proto::common::{MessageMode, RepoProvider, RepoRef, ThreadState, TurnStatus};
use nanode_proto::events::{Delta, Event, EventData};
use serde_json::Value;
use uuid::Uuid;

use super::args::NewArgs;
use super::{Ctx, EXIT_ABORTED, EXIT_FAILED};
use crate::client::{Connection, Handler};
use crate::log::{DeltaOutcome, ThreadLog};
use crate::output::Printer;

/// A created thread and the `client_msg_id` of its first message, if any.
struct Created(nanode_proto::client::Thread, Option<String>);

async fn create(ctx: &Ctx, a: &NewArgs) -> anyhow::Result<Created> {
    let repo = match &a.repo {
        None => None,
        Some(full) => {
            let (owner, name) = full
                .split_once('/')
                .filter(|(o, n)| !o.is_empty() && !n.is_empty() && !n.contains('/'))
                .context("--repo takes owner/name")?;
            Some(RepoRef {
                provider: RepoProvider::Github,
                owner: owner.to_owned(),
                name: name.to_owned(),
                base_branch: a.base.clone(),
            })
        }
    };
    let message = a.message.as_ref().map(|text| NewMessage {
        client_msg_id: Uuid::new_v4().to_string(),
        text: text.clone(),
        mode: a.steer.then_some(MessageMode::Steer),
    });
    let client_msg_id = message.as_ref().map(|m| m.client_msg_id.clone());
    let thread = ctx
        .api
        .create_thread(&CreateThread {
            id: Uuid::new_v4(),
            title: a.title.clone(),
            repo,
            model: a.model.clone(),
            effort: None,
            message,
            parent_thread_id: a.parent,
        })
        .await?;
    Ok(Created(thread, client_msg_id))
}

/// `nanode new`: starts a thread and leaves it.
pub(super) async fn new(ctx: &Ctx, a: &NewArgs) -> anyhow::Result<()> {
    let Created(thread, _) = create(ctx, a).await?;
    ctx.print(&thread, || format!("{} {}", thread.id, thread.title))
}

/// Follows a thread until the turn one message started ends.
struct RunWatch {
    printer: Printer,
    client_msg_id: String,
    input_seq: Option<i64>,
    turn: Option<Uuid>,
    outcome: Option<u8>,
}

impl Handler for RunWatch {
    fn received(&mut self, text: &str) {
        self.printer.received(text);
    }

    fn record(&mut self, record: &Value) {
        self.printer.record(record);
    }

    fn delta(&mut self, log: &ThreadLog, delta: &Delta, outcome: &DeltaOutcome) {
        self.printer.delta(log, delta, outcome);
    }

    fn applied(&mut self, log: &ThreadLog, event: &Event) -> ControlFlow<()> {
        let _ = self.printer.applied(log, event);
        match event.parse() {
            Ok(EventData::MessageUser(m)) if m.client_msg_id == self.client_msg_id => {
                self.input_seq = Some(event.seq);
            }
            Ok(EventData::TurnStarted(t)) if self.input_seq.is_some_and(|s| t.input_seqs.contains(&s)) => {
                self.turn = event.turn_id;
            }
            Ok(EventData::InputConsumed(c)) if Some(c.input_seq) == self.input_seq => {
                match event.turn_id {
                    Some(turn) => self.turn = Some(turn),
                    // Handled without a turn: nothing more to wait for.
                    None => {
                        self.outcome = Some(0);
                        return ControlFlow::Break(());
                    }
                }
            }
            Ok(EventData::InputCancelled(c)) if self.input_seq.is_some_and(|s| c.input_seqs.contains(&s)) => {
                self.outcome = Some(EXIT_ABORTED);
                return ControlFlow::Break(());
            }
            Ok(EventData::TurnCompleted(t)) if event.turn_id.is_some() && event.turn_id == self.turn => {
                self.outcome = Some(match t.status {
                    TurnStatus::Completed => 0,
                    TurnStatus::Aborted => EXIT_ABORTED,
                    _ => EXIT_FAILED,
                });
                return ControlFlow::Break(());
            }
            // The thread gave up (it could not wake, say) before the turn
            // ended or began: no `turn.completed` is coming. Only a failure
            // after this run's own message counts, not one in the history.
            Ok(EventData::ThreadState(s))
                if s.state == ThreadState::Failed && self.input_seq.is_some_and(|i| event.seq > i) =>
            {
                if !self.printer.is_json() {
                    eprintln!("nanode: {}", failed_thread(s.detail.as_deref()));
                }
                self.outcome = Some(EXIT_FAILED);
                return ControlFlow::Break(());
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }
}

/// What `run` says when the thread fails under it.
fn failed_thread(detail: Option<&str>) -> String {
    match detail {
        Some(detail) if !detail.is_empty() => format!("the thread failed: {detail}"),
        _ => "the thread failed".to_owned(),
    }
}

pub(super) async fn run(ctx: &Ctx, a: &NewArgs) -> anyhow::Result<ExitCode> {
    if a.message.is_none() {
        bail!("run needs a message");
    }
    let Created(thread, client_msg_id) = create(ctx, a).await?;
    ctx.say(&format!("thread {}", thread.id));
    let mut watch = RunWatch {
        printer: Printer::new(ctx.json),
        client_msg_id: client_msg_id.unwrap_or_default(),
        input_seq: None,
        turn: None,
        outcome: None,
    };
    let mut conn = Connection::new(ctx.api.clone(), ctx.settings.device_id()?);
    conn.follow(thread.id, Some(0));
    conn.run(&mut watch).await?;
    Ok(ExitCode::from(watch.outcome.unwrap_or(1)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn run_watch() -> RunWatch {
        RunWatch {
            printer: Printer::new(false),
            client_msg_id: "m-run".to_owned(),
            input_seq: None,
            turn: None,
            outcome: None,
        }
    }

    fn event(log: &ThreadLog, seq: i64, ty: &str, turn: Option<Uuid>, data: Value) -> Event {
        serde_json::from_value(json!({
            "thread_id": log.thread_id, "seq": seq, "ts": "2026-12-04T01:02:03.123Z",
            "type": ty, "turn_id": turn, "data": data,
        }))
        .expect("an event")
    }

    fn failed(log: &ThreadLog, seq: i64) -> Event {
        event(
            log,
            seq,
            "thread.state",
            None,
            json!({"state": "failed", "reason": "error", "detail": "start_daemon: provider error: no"}),
        )
    }

    fn message(log: &ThreadLog, seq: i64, client_msg_id: &str) -> Event {
        event(
            log,
            seq,
            "message.user",
            None,
            json!({"client_msg_id": client_msg_id, "text": "hi", "mode": "queue"}),
        )
    }

    #[test]
    fn run_ends_failed_when_the_thread_fails_after_its_message() {
        let log = ThreadLog::new(Uuid::now_v7(), None);
        let mut watch = run_watch();
        // A failure in the history, and another sender's message, before
        // this run's message: not this run's.
        assert!(watch.applied(&log, &failed(&log, 1)).is_continue());
        assert!(watch.applied(&log, &message(&log, 2, "m-other")).is_continue());
        assert!(watch.applied(&log, &failed(&log, 3)).is_continue());
        assert_eq!(watch.outcome, None);
        assert!(watch.applied(&log, &message(&log, 4, "m-run")).is_continue());
        let waking = event(
            &log,
            5,
            "thread.state",
            None,
            json!({"state": "waking", "reason": "user_message"}),
        );
        assert!(watch.applied(&log, &waking).is_continue());
        assert!(watch.applied(&log, &failed(&log, 6)).is_break());
        assert_eq!(watch.outcome, Some(EXIT_FAILED));
    }

    #[test]
    fn run_ends_failed_when_the_thread_fails_during_its_turn() {
        let log = ThreadLog::new(Uuid::now_v7(), None);
        let mut watch = run_watch();
        let turn = Uuid::now_v7();
        assert!(watch.applied(&log, &message(&log, 1, "m-run")).is_continue());
        let started = event(
            &log,
            2,
            "turn.started",
            Some(turn),
            json!({"trigger": "user", "input_seqs": [1]}),
        );
        assert!(watch.applied(&log, &started).is_continue());
        assert_eq!(watch.turn, Some(turn));
        assert!(watch.applied(&log, &failed(&log, 3)).is_break());
        assert_eq!(watch.outcome, Some(EXIT_FAILED));
    }

    #[test]
    fn a_failed_thread_says_why() {
        assert_eq!(
            failed_thread(Some("start_daemon: provider error: no")),
            "the thread failed: start_daemon: provider error: no"
        );
        assert_eq!(failed_thread(Some("")), "the thread failed");
        assert_eq!(failed_thread(None), "the thread failed");
    }
}
