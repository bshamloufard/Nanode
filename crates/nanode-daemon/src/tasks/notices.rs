//! Telling the agent that its tasks ended: which notices wait, when they are
//! given, and the wait at the end of a run (harness-pi.md, Background tasks).

use chrono::{DateTime, Utc};
use nanode_proto::TaskState;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

use super::wording::{human, shown};
use super::{Inner, State, Tasks, duration_ms};
use crate::sync::lock;

/// The socket method that waits at the end of a run.
pub const SETTLE: &str = "notes.settle";

/// The first line of every notice.
pub const NOTICE_HEADER: &str = "[Nanode notice: automated, not a message from the user]";

impl Tasks {
    /// The notices not yet given, as one text (empty for none). At the
    /// start of a run (`at_start`) the tasks still running are listed too,
    /// so that the agent knows of them whatever it remembers.
    pub fn take_notes(&self, at_start: bool) -> String {
        let mut st = lock(&self.inner.state);
        let taken = take_notices(&mut st);
        if !taken.is_empty() {
            self.save(&st);
        }
        let mut sections = taken.sections();
        if at_start {
            let now = Utc::now();
            let running: Vec<String> = st
                .tasks
                .iter()
                .filter(|t| t.info.state == TaskState::Running)
                .map(|t| {
                    format!(
                        "- {} `{}`, running for {}{}",
                        t.info.task_id,
                        shown(&t.info.command, 120),
                        human(duration_ms(t.info.started_at, now)),
                        if t.info.notify {
                            "; you are told when it ends"
                        } else {
                            ""
                        }
                    )
                })
                .collect();
            if !running.is_empty() {
                sections.push(format!(
                    "Background tasks still running (task_output reads their output, task_stop ends them):\n{}",
                    running.join("\n")
                ));
            }
        }
        drop(st);
        join_notices(&sections, self.inner.limits.result_cap)
    }

    /// The end of a run (Pi's `agent_before_settle`): the notices not yet
    /// given, at once if there are any. Otherwise, with `hold`, while a
    /// task started with `notify` runs, waits until one of: a task ends
    /// (its notice), [`Limits::hold`] passes (a notice naming the tasks
    /// still running, which from then on keep no run open), or the core no
    /// longer lets the run wait ([`Tasks::set_gate`]: an input for the
    /// harness, an abort, the harness gone, the daemon stopping; empty).
    /// Empty when there is nothing to say and nothing to wait for. While
    /// the core lets nothing be told (an abort, the harness gone, the
    /// daemon stopping), empty, and the notices stay.
    #[cfg(test)]
    pub async fn settle(&self, hold: bool) -> String {
        self.settle_taking(hold).await.0
    }

    /// [`Tasks::settle`], with what it took, to be given back
    /// ([`Tasks::give_back`]) if the answer cannot be given. Pi's extension
    /// asks it over the socket (`notes.settle`); under Claude Code the
    /// core asks it itself at the end of a run.
    pub async fn settle_taking(&self, hold: bool) -> (String, Taken) {
        let deadline = Instant::now() + self.inner.limits.hold;
        let mut guard: Option<HoldGuard<'_>> = None;
        loop {
            let changed = self.inner.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut st = lock(&self.inner.state);
                if st.stopped || !st.deliver {
                    return (String::new(), Taken::default());
                }
                let taken = take_notices(&mut st);
                if !taken.is_empty() {
                    self.save(&st);
                    drop(st);
                    let text = join_notices(&taken.sections(), self.inner.limits.result_cap);
                    return (text, taken);
                }
                let waits = st
                    .tasks
                    .iter()
                    .filter(|t| t.holds && t.info.state == TaskState::Running)
                    .count();
                if !hold || !st.hold_allowed || waits == 0 {
                    return (String::new(), Taken::default());
                }
                if guard.is_none() {
                    st.holding += 1;
                    guard = Some(HoldGuard(&self.inner));
                    tracing::info!(tasks = waits, "a run waits for its background tasks");
                }
            }
            if tokio::time::timeout_at(deadline, changed.as_mut()).await.is_err() {
                return (self.hold_ended(), Taken::default());
            }
        }
    }

    /// Notices taken for an answer that could not be given: they wait
    /// again, for the next delivery. A task forgotten meanwhile is counted
    /// as one more dropped.
    pub fn give_back(&self, taken: Taken) {
        if taken.is_empty() {
            return;
        }
        let mut st = lock(&self.inner.state);
        st.dropped += taken.dropped;
        for (id, notice) in taken.notices {
            match st.task_mut(&id) {
                Some(task) if task.notice.is_none() => task.notice = Some(notice),
                Some(_) => {}
                None => st.dropped += 1,
            }
        }
        self.save(&st);
        tracing::info!("background task notices kept for a later delivery");
    }

    /// A wait reached [`Limits::hold`]: the tasks that held it no longer
    /// hold any run, and the agent is told.
    fn hold_ended(&self) -> String {
        let mut st = lock(&self.inner.state);
        let now = Utc::now();
        let mut lines = Vec::new();
        for t in st
            .tasks
            .iter_mut()
            .filter(|t| t.holds && t.info.state == TaskState::Running)
        {
            t.holds = false;
            lines.push(format!(
                "- {} `{}`, running for {}",
                t.info.task_id,
                shown(&t.info.command, 120),
                human(duration_ms(t.info.started_at, now))
            ));
        }
        drop(st);
        if lines.is_empty() {
            return String::new();
        }
        tracing::info!(
            tasks = lines.len(),
            "a run stopped waiting for its background tasks"
        );
        let minutes = self.inner.limits.hold.as_secs() / 60;
        join_notices(
            &[format!(
                "These background tasks are still running after {minutes} minutes of waiting, and no longer keep \
                 your turn open:\n{}\nYou are still told when each ends: at a later tool result, or at the start \
                 of your next turn. Use task_output to look at one, task_stop to end one.",
                lines.join("\n")
            )],
            self.inner.limits.result_cap,
        )
    }
}

/// Counts a wait while it lasts.
struct HoldGuard<'a>(&'a Inner);

impl Drop for HoldGuard<'_> {
    fn drop(&mut self) {
        let mut st = lock(&self.0.state);
        st.holding = st.holding.saturating_sub(1);
    }
}

/// `notes.settle` on the local socket: answered by [`Tasks::settle`]; a
/// client that closes its side gives up the wait.
pub async fn serve_settle<R, W>(
    tasks: &Tasks,
    params: Value,
    mut read: R,
    mut write: W,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let hold = params.get("hold").and_then(Value::as_bool).unwrap_or(true);
    let settle = tasks.settle_taking(hold);
    tokio::pin!(settle);
    let mut buf = [0u8; 256];
    loop {
        tokio::select! {
            (text, taken) = &mut settle => {
                let body = json!({"ok": true, "result": {"text": text}});
                let sent = match write.write_all(format!("{body}\n").as_bytes()).await {
                    Ok(()) => write.shutdown().await,
                    Err(e) => Err(e),
                };
                if sent.is_err() {
                    // The run did not get them: the next delivery does.
                    tasks.give_back(taken);
                }
                return sent;
            }
            n = read.read(&mut buf) => {
                if matches!(n, Ok(0) | Err(_)) {
                    return Ok(());
                }
            }
        }
    }
}

/// Notices taken from the tasks, for one delivery.
#[derive(Default)]
pub struct Taken {
    /// Task id and notice, oldest end first.
    notices: Vec<(String, String)>,
    /// Ended tasks forgotten before their notice was given.
    dropped: usize,
}

impl Taken {
    fn is_empty(&self) -> bool {
        self.notices.is_empty() && self.dropped == 0
    }

    /// What the agent is told, one section each.
    fn sections(&self) -> Vec<String> {
        let mut sections = Vec::new();
        if self.dropped > 0 {
            sections.push(format!(
                "{} earlier background tasks ended and are no longer remembered; task_output with no id lists \
                 the tasks still known.",
                self.dropped
            ));
        }
        sections.extend(self.notices.iter().map(|(_, n)| n.clone()));
        sections
    }
}

/// The notices waiting, oldest end first, each taken.
fn take_notices(st: &mut State) -> Taken {
    let mut waiting: Vec<(DateTime<Utc>, String, String)> = st
        .tasks
        .iter_mut()
        .filter_map(|t| {
            let at = t.info.ended_at.unwrap_or(t.info.started_at);
            t.notice.take().map(|n| (at, t.info.task_id.clone(), n))
        })
        .collect();
    waiting.sort_by_key(|(at, _, _)| *at);
    Taken {
        notices: waiting.into_iter().map(|(_, id, n)| (id, n)).collect(),
        dropped: std::mem::take(&mut st.dropped),
    }
}

/// Notices as the agent gets them: the header, then each, within `cap`
/// bytes. What does not fit is named, not quoted.
pub(super) fn join_notices(sections: &[String], cap: usize) -> String {
    if sections.is_empty() {
        return String::new();
    }
    let mut text = String::from(NOTICE_HEADER);
    let mut left_out = 0;
    for section in sections {
        if left_out == 0 && text.len() + 2 + section.len() + 200 <= cap {
            text.push_str("\n\n");
            text.push_str(section);
        } else {
            left_out += 1;
        }
    }
    if left_out > 0 {
        text.push_str(&format!(
            "\n\n{left_out} more background task notices did not fit here; task_output with no id lists every task."
        ));
    }
    text
}
