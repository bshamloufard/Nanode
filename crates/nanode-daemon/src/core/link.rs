//! The core's side of the connection: what `hello` says, what a `welcome`
//! settles, the messages after it, and the daemon's `status`
//! (daemon-protocol.md).

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use nanode_proto::daemon::{
    Capability, ControlToDaemon, DaemonToControl, HarnessStatus, RestoreDone, Status, Welcome,
};
use nanode_proto::{CancelReason, Secret};
use url::Url;
use uuid::Uuid;

use super::approvals::Waiter;
use super::capsules::Restoring;
use super::inputs::Waiting;
use super::{Core, Msg};
use crate::messages::HelloState;
use crate::secrets;
use crate::uplink::Uplink;

/// What the last `status` said, to send one on every change.
pub(super) type StatusState = (
    Option<Uuid>,
    i64,
    HarnessStatus,
    bool,
    nanode_proto::DesktopInfo,
    Vec<nanode_proto::TerminalInfo>,
    // The tasks, without their output's size: output alone sends none.
    Vec<nanode_proto::TaskInfo>,
);

/// How long a git token is taken to be good for after it arrives. Tokens
/// are opaque to the sandbox; they live 15 minutes (daemon-protocol.md)
/// and the control plane sends new ones when a third of that is left.
const GIT_TOKEN_LIFE: chrono::TimeDelta = chrono::TimeDelta::minutes(14);

/// The connection to the control plane.
pub(super) struct Link {
    /// Where messages go; `None` while there is no connection.
    to: Option<Uplink>,
    /// Events may be sent (not while a `welcome` is acted on).
    pub(super) ready: bool,
    /// Counts connections, so an answer never goes to a later one.
    pub(super) generation: u64,
    /// Since when there is none.
    down_since: Option<Instant>,
    /// It was gone for so long that the run was aborted: no new work starts
    /// until the next `welcome`.
    pub(super) offline: bool,
}

impl Link {
    /// Not connected yet.
    pub(super) fn new() -> Self {
        Self {
            to: None,
            ready: false,
            generation: 0,
            down_since: Some(Instant::now()),
            offline: false,
        }
    }

    /// Where an answer to a request of this connection goes.
    pub(super) fn uplink(&self) -> Option<Uplink> {
        self.to.clone()
    }

    /// The connection, while it is far behind with what it was given.
    pub(super) fn behind(&self) -> Option<Uplink> {
        self.to.as_ref().filter(|to| !to.has_room()).cloned()
    }

    /// Whether it has been gone for `limit` at `now`.
    pub(super) fn gone_for(&self, limit: Duration, now: Instant) -> bool {
        self.down_since
            .is_some_and(|since| now.duration_since(since) >= limit)
    }

    fn connected(&mut self, to: Uplink) {
        self.to = Some(to);
        self.ready = false;
        self.down_since = None;
        self.offline = false;
    }

    fn disconnected(&mut self) {
        self.to = None;
        self.ready = false;
        self.down_since = Some(Instant::now());
        self.generation += 1;
    }
}

/// The token of the git proxy, and until when it is taken to be good.
pub(super) struct GitToken {
    pub(super) token: Secret,
    pub(super) until: DateTime<Utc>,
}

impl Core {
    pub(super) fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Hello(reply) => {
                // Saying hello again, the machine runs: after a pause it
                // was resumed, so the desktop may start again.
                self.desktop.release();
                let _ = reply.send(HelloState {
                    harness: if self.is_claude() {
                        nanode_proto::Harness::ClaudeCode
                    } else {
                        nanode_proto::Harness::Pi
                    },
                    harness_version: self.harness_version(),
                    last_input_seq: self.mark.mark(),
                    next_event_n: self.outbox.next_n(),
                    turn_id: self.visible_turn(),
                    open_approvals: self
                        .approvals
                        .iter()
                        .filter(|a| !matches!(a.waiter, Waiter::Gone))
                        .filter_map(|a| a.approval_id)
                        .collect(),
                    capabilities: capabilities(
                        self.desktop.unavailable().is_none(),
                        crate::record::can_record(),
                    ),
                });
            }
            Msg::Connected {
                welcome,
                link,
                control_url,
                opened_with,
            } => self.on_welcome(*welcome, link, control_url, &opened_with),
            Msg::Control(msg) => self.on_control(*msg),
            Msg::Disconnected => {
                self.link.disconnected();
                self.requests.forget_ids();
                // A `capsule.write` is answered on its own connection only;
                // the control plane asks again on the next.
                self.captures.forget_waiters();
            }
            Msg::Stop(_) => unreachable!("handled in run"),
        }
    }

    fn on_welcome(&mut self, welcome: Welcome, link: Uplink, control_url: Url, opened_with: &str) {
        self.link.connected(link);
        self.thread_id = Some(welcome.thread_id);
        self.redactor.add("daemon_token", opened_with);
        self.redactor.add("session_token", welcome.session_token.expose());
        self.set_tokens(&welcome.proxy_token, &welcome.git_token);
        self.target.send_modify(|t| t.control_url = Some(control_url));
        // Sent with the requests below, before the harness can start.
        self.ask_secrets(false);

        // The first message after `welcome` confirms the session token's save.
        self.maybe_status(true);

        // Number the held events against what the control plane has taken.
        let closed = welcome
            .closed_turn_id
            .filter(|t| self.turn.as_ref().is_some_and(|turn| turn.id == *t));
        let rebased = self.outbox.rebase(welcome.acked_event_n, welcome.closed_turn_id);
        self.acknowledge(&rebased.acked);
        if let Some(turn) = self.turn.as_mut()
            && turn.started_tag.is_some_and(|t| rebased.dropped.contains(&t))
        {
            turn.started_dropped = true;
        }
        // Fates carried by dropped events go out again, without the turn.
        self.resend_fates(&rebased.dropped);
        if let Some(turn) = closed.and(self.turn.as_mut()) {
            turn.closed_by_control = true;
            self.closed_turn = Some(turn.id);
            tracing::info!(turn_id = %turn.id, "the control plane closed the open turn; aborting it");
            self.abort_run(None, CancelReason::TurnClosed);
        }

        match self.config.as_mut() {
            None => self.config = Some(welcome.config.clone()),
            // A daemon resumed after a pause: the model may have changed
            // while it slept (daemon-protocol.md, Model changes).
            Some(config) => config.model.clone_from(&welcome.config.model),
        }
        for resolution in &welcome.resolved_approvals {
            self.on_resolved(resolution);
        }
        if let Some(abort) = &welcome.abort {
            self.on_abort(abort);
        }
        // The control plane offers a restore on every welcome until it has
        // its `restore.done`. One this daemon is running is ignored; the
        // result of one it finished is sent again (below).
        let asks_restore = welcome.restore.is_some();
        if let Some(restore) = welcome.restore {
            let n = restore.manifest.n.unwrap_or(0);
            if !matches!(self.restoring, Restoring::No | Restoring::Asked(_)) {
                // Under way, or done.
            } else if self.mark.restored_n() == Some(n) {
                // A daemon that started again in a home already restored.
                self.restoring = Restoring::Done(RestoreDone {
                    ok: true,
                    capsule_n: n,
                    last_input_seq: self.mark.mark(),
                    error: None,
                    warnings: Vec::new(),
                });
            } else if !self.setup_started {
                self.restoring = Restoring::Asked(Box::new(restore));
            }
        }
        if !self.setup_started && !self.harness.is_blocked() {
            self.setup_started = true;
            if self.harness_installed() {
                self.start_setup();
            }
        }

        // Resend what is not acknowledged, in order, then the repair deltas.
        self.link.ready = true;
        for event in self.outbox.held() {
            self.send(DaemonToControl::Event(event));
        }
        for request in self.requests.number_all() {
            self.send(DaemonToControl::Req(request));
        }
        if self.visible_turn().is_some() {
            let deltas: Vec<_> = self
                .items
                .repair()
                .into_iter()
                .chain(self.children.repair())
                .collect();
            for delta in deltas {
                self.send(DaemonToControl::Delta(delta));
            }
        }
        if asks_restore && let Restoring::Done(done) = &self.restoring {
            self.send(DaemonToControl::RestoreDone(done.clone()));
        }
    }

    fn on_control(&mut self, msg: ControlToDaemon) {
        match msg {
            ControlToDaemon::EventAck(ack) => {
                if let Some(seq) = ack.seq {
                    self.acked_seq = self.acked_seq.max(seq);
                }
                let tags = self.outbox.ack(ack.n);
                self.acknowledge(&tags);
            }
            ControlToDaemon::Input(input) => {
                // An input means the thread runs: a pause, if one was on
                // its way, gave way, and the desktop may start again.
                self.desktop.release();
                self.on_input(Waiting {
                    seq: input.seq,
                    kind: input.kind,
                    mode: input.mode,
                    text: input.text,
                });
            }
            ControlToDaemon::Config(change) => {
                if let Some(config) = self.config.as_mut()
                    && config.model != change.model
                {
                    tracing::info!(model = %change.model, "the thread's model changed");
                    config.model = change.model;
                }
            }
            ControlToDaemon::Abort(abort) => self.on_abort(&abort),
            ControlToDaemon::ApprovalResolved(resolution) => self.on_resolved(&resolution),
            ControlToDaemon::Token(tokens) => self.set_tokens(&tokens.proxy_token, &tokens.git_token),
            ControlToDaemon::SecretsChanged(_) => self.ask_secrets(true),
            ControlToDaemon::ClaudePlanChanged(_) => self.on_plan_changed(),
            ControlToDaemon::Req(req) => self.on_control_request(req),
            ControlToDaemon::Res(res) => self.on_response(res),
            ControlToDaemon::Welcome(_) => tracing::warn!("a second welcome on one connection ignored"),
            ControlToDaemon::Unknown { tag, .. } => tracing::debug!(%tag, "unknown message ignored"),
        }
    }

    fn set_tokens(&mut self, proxy: &Secret, git: &Secret) {
        self.redactor.add("proxy_token", proxy.expose());
        self.redactor.add("git_token", git.expose());
        self.git_token = Some(GitToken {
            token: git.clone(),
            until: Utc::now() + GIT_TOKEN_LIFE,
        });
        self.target.send_modify(|t| t.proxy_token = Some(proxy.clone()));
    }

    /// Sends on the connection, when there is one. What the agent wrote
    /// into a request, an answer or a restore's result is scrubbed here;
    /// events are scrubbed before they are kept, deltas as they are made.
    pub(super) fn send(&mut self, msg: DaemonToControl) {
        let msg = secrets::scrub_message(&self.redactor, msg);
        if let Some(to) = &self.link.to
            && to.send(msg).is_err()
        {
            self.link.to = None;
            self.link.ready = false;
        }
    }

    pub(super) fn maybe_status(&mut self, force: bool) {
        if self.link.to.is_none() {
            return;
        }
        let now_state = (
            self.visible_turn(),
            self.mark.mark(),
            self.harness.status.clone(),
            self.dirty(),
            self.desktop.info(),
            self.terms.list(),
            self.tasks
                .list()
                .into_iter()
                .map(|t| nanode_proto::TaskInfo { output_bytes: 0, ..t })
                .collect::<Vec<_>>(),
        );
        let due = self.last_status_at.elapsed() >= self.timing.status;
        if !force && !due && self.last_status.as_ref() == Some(&now_state) {
            return;
        }
        if due && (self.items.tool_running() || self.tasks.holding()) && self.harness.running.is_some() {
            // A tool call is executing, or the run waits for its background
            // tasks: its silence is not inactivity.
            self.last_activity = Utc::now();
        }
        // Output sent to a terminal's attach, and input from one, count.
        if let Some(at) = self.terms.last_activity()
            && at > self.last_activity
        {
            self.last_activity = at;
        }
        self.last_status = Some(now_state.clone());
        self.last_status_at = Instant::now();
        let (turn_id, last_input_seq, harness, dirty, desktop, terminals, _) = now_state;
        self.send(DaemonToControl::Status(Status {
            turn_id,
            last_input_seq,
            last_activity_at: self.last_activity,
            terminals,
            tasks: self.tasks.list(),
            desktop,
            dirty,
            harness,
        }));
    }

    /// The open turn as the control plane knows it.
    pub(super) fn visible_turn(&self) -> Option<Uuid> {
        self.turn.as_ref().filter(|t| !t.closed_by_control).map(|t| t.id)
    }
}

/// `hello.capabilities`: `terminals` always, `desktop` when the desktop
/// can run, and `record` when a recording can be made of it.
fn capabilities(desktop: bool, record: bool) -> Vec<Capability> {
    match (desktop, record) {
        (true, true) => vec![Capability::Terminals, Capability::Desktop, Capability::Record],
        (true, false) => vec![Capability::Terminals, Capability::Desktop],
        (false, _) => vec![Capability::Terminals],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_says_record_when_the_recorder_can_run() {
        assert_eq!(
            capabilities(true, true),
            [Capability::Terminals, Capability::Desktop, Capability::Record]
        );
        assert_eq!(
            capabilities(true, false),
            [Capability::Terminals, Capability::Desktop]
        );
        assert_eq!(capabilities(false, true), [Capability::Terminals]);
    }
}
