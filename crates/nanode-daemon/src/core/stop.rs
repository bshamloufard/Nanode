//! How the agent is stopped: for good when the daemon exits, and at once when
//! the machine's firewall goes away.

use std::time::Duration;

use nanode_proto::codes;
use nanode_proto::daemon::HarnessStatus;
use nanode_proto::events::NoticeLevel;
use tokio::sync::mpsc;

use super::{Core, Internal};

/// How long the harness has at each step of its stop (its input closed,
/// `SIGTERM`, `SIGKILL`) when the daemon exits.
const HARNESS_STOP_GRACE: Duration = Duration::from_secs(5);

/// How long the browser and a recording have to end when the daemon exits.
const TOOLS_STOP_WAIT: Duration = Duration::from_secs(20);

/// How long the core has to stop. Longer than the longest `shut_down` waits
/// for: the subagents (9 s), then the harness (three times
/// [`HARNESS_STOP_GRACE`]), then the longest of the screen, the terminals
/// and the background tasks (30 s). Cut short, it would leave the agent's
/// processes running and their ends unsaid.
pub const STOP_BUDGET: Duration = Duration::from_secs(60);

/// Why no terminal is made when the agent's processes may not run.
pub(super) const UNSAFE_TO_RUN: &str =
    "the agent's processes cannot run safely on this machine; see the notice";

impl Core {
    /// The firewall's rules went away while the daemon ran and could not be
    /// put back: the agent stops as if they had never been added. The
    /// harness and every terminal end, none starts again, and the owner
    /// gets the notice a firewall that cannot be added gives at start.
    pub(super) fn on_firewall_lost(&mut self, message: &str) {
        self.harness_blocked = true;
        self.harness = HarnessStatus::Unavailable;
        self.restart_at = None;
        self.terms.refuse(UNSAFE_TO_RUN.to_owned());
        let terms = self.terms.clone();
        tokio::spawn(async move { terms.end_all().await });
        self.tasks.refuse(UNSAFE_TO_RUN.to_owned());
        let tasks = self.tasks.clone();
        tokio::spawn(async move { tasks.end_all().await });
        self.agents.refuse(UNSAFE_TO_RUN.to_owned());
        self.agents.end_all("the machine's firewall went away");
        // Its exit is handled as any other, and it is not restarted.
        if let Some(pi) = self.pi.take() {
            tokio::spawn(pi.stop(Duration::from_secs(1)));
        }
        let message = format!("{message}; the harness is stopped");
        self.notice(NoticeLevel::Error, codes::HARNESS_UNAVAILABLE, &message);
    }

    pub(super) async fn shut_down(&mut self) {
        self.stopping = true;
        // A run waiting for its tasks lets the harness stop; their notices
        // stay in the registry.
        self.tasks.set_gate(false, false);
        self.cancel_approvals();
        // Before the harness: its `run_subagent` calls then end at once.
        self.agents.shutdown().await;
        if let Some(pi) = self.pi.take() {
            pi.stop(HARNESS_STOP_GRACE).await;
        }
        // All after the harness, so that no tool call or command starts one
        // again; none of the three needs another.
        let screen = async {
            if tokio::time::timeout(TOOLS_STOP_WAIT, self.tools.stop())
                .await
                .is_err()
            {
                tracing::warn!("the screen tools did not stop in time");
            }
            // Nothing starts it again on the way out.
            self.desktop.hold();
            self.desktop.stop("shutdown").await;
        };
        // The tasks' ends are reported by the run loop's caller
        // (`drain_task_reports`).
        tokio::join!(screen, self.terms.shutdown(), self.tasks.shutdown());
    }

    /// The task reports made while the core shut down, as events: the
    /// connection sends what is queued before it closes.
    pub(super) fn drain_task_reports(&mut self, internal_rx: &mut mpsc::UnboundedReceiver<Internal>) {
        while let Ok(internal) = internal_rx.try_recv() {
            if let Internal::Task(report) = internal {
                self.on_task_report(report);
            }
        }
    }
}
