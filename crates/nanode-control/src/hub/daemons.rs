//! The daemon connection of each thread: the commands sent to it, and the
//! machine it reports.

use std::collections::HashSet;

use nanode_proto::Event;
use nanode_proto::common::{ControlHolder, DesktopInfo, TaskInfo, TerminalInfo};
use nanode_proto::daemon::{Abort, ApprovalResolution, ControlCall, Response};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::tasks::cap_tasks;
use super::thread::ThreadHub;
use super::{ConnId, Hub};

/// What the hub tells a thread's daemon connection.
#[derive(Debug)]
pub enum DaemonCmd {
    /// A committed input event to deliver.
    Input(Event),
    /// Stop the open turn.
    Abort(Abort),
    /// A decision on an approval.
    Approval(ApprovalResolution),
    /// Close the connection with this code.
    Close(u16),
    /// Stop sending inputs: the thread is pausing.
    HoldInputs,
    /// Send the inputs held back, and make the thread `active` again if
    /// the harness runs: a message won over a pause.
    ReleaseInputs,
    /// A control-plane request (`capsule.write`, `shutdown`); the answer
    /// goes to `reply`. Dropped unanswered when the connection ends.
    Request {
        /// The method and its params.
        call: ControlCall,
        /// Where the answer goes.
        reply: tokio::sync::oneshot::Sender<Response>,
    },
    /// `term.open` for a client's attach. The connection hands the answer
    /// to the terminal relay under `ticket` before it reads another frame,
    /// then tells `reply` whether the attach was made.
    TermOpen {
        /// The params.
        open: nanode_proto::daemon::TermOpen,
        /// The relay's opening.
        ticket: u64,
        /// `Ok` once `term.attached` is queued to the client; the daemon's
        /// error otherwise. Dropped unanswered when the connection ends.
        reply: tokio::sync::oneshot::Sender<Result<(), nanode_proto::common::ErrorInfo>>,
    },
    /// A control-plane request whose answer nobody waits for
    /// (`term.resize`, `term.detach`).
    Notify(ControlCall),
    /// The user's secrets changed: send `secrets.changed`.
    SecretsChanged,
    /// The user's Claude plan or Anthropic key changed: send
    /// `claude_plan.changed`.
    ClaudePlanChanged,
}

/// The registered daemon connection of a thread.
#[derive(Debug, Clone)]
pub struct DaemonLink {
    /// The connection.
    pub conn: ConnId,
    /// The generation it holds a token for.
    pub generation: i64,
    /// Commands to it.
    pub tx: mpsc::UnboundedSender<DaemonCmd>,
}

impl Hub {
    /// The terminals, background tasks and desktop the daemon reported,
    /// for `caught_up`. Returns the desktop as it was before.
    pub fn set_machine(
        &self,
        thread_id: Uuid,
        terminals: Vec<TerminalInfo>,
        tasks: Vec<TaskInfo>,
        desktop: DesktopInfo,
    ) -> DesktopInfo {
        let mut inner = self.lock();
        let thread = inner.threads.entry(thread_id).or_default();
        thread.terminals = terminals;
        thread.tasks = tasks;
        cap_tasks(thread_id, &mut thread.tasks);
        std::mem::replace(&mut thread.desktop, desktop)
    }

    /// The desktop as a `desktop.state` event reported it, for `caught_up`.
    /// Returns the desktop as it was before.
    pub fn set_desktop(&self, thread_id: Uuid, desktop: DesktopInfo) -> DesktopInfo {
        let mut inner = self.lock();
        let thread = inner.threads.entry(thread_id).or_default();
        std::mem::replace(&mut thread.desktop, desktop)
    }

    // ---- Daemon connections ----------------------------------------------

    /// Make `link` the thread's daemon connection. Returns the one it
    /// replaces.
    pub fn register_daemon(&self, thread_id: Uuid, link: DaemonLink) -> Option<DaemonLink> {
        self.lock().daemons.insert(thread_id, link)
    }

    /// Forget the thread's daemon connection if it is still `conn`. With no
    /// daemon to report it, the desktop is not known to run: `caught_up`
    /// says it is not, with the agent holding it, until a daemon reports
    /// again. Nor are its background tasks known: `caught_up` lists none
    /// until a daemon reports them (a machine that sleeps stops them, and
    /// a replaced one has lost them).
    pub fn unregister_daemon(&self, thread_id: Uuid, conn: ConnId) {
        let mut inner = self.lock();
        if inner.daemons.get(&thread_id).is_some_and(|l| l.conn == conn) {
            inner.daemons.remove(&thread_id);
            if let Some(thread) = inner.threads.get_mut(&thread_id) {
                thread.desktop = DesktopInfo {
                    running: false,
                    control: ControlHolder::Agent,
                };
                thread.tasks.clear();
            }
        }
    }

    /// The desktop as the thread's daemon last reported it.
    pub fn desktop(&self, thread_id: Uuid) -> DesktopInfo {
        self.lock()
            .threads
            .get(&thread_id)
            .map_or_else(|| ThreadHub::default().desktop, |t| t.desktop.clone())
    }

    /// The thread's daemon connection.
    pub fn daemon(&self, thread_id: Uuid) -> Option<DaemonLink> {
        self.lock().daemons.get(&thread_id).cloned()
    }

    /// Send a command to the thread's daemon connection. False when none is
    /// connected.
    pub fn to_daemon(&self, thread_id: Uuid, cmd: DaemonCmd) -> bool {
        match self.lock().daemons.get(&thread_id) {
            Some(link) => link.tx.send(cmd).is_ok(),
            None => false,
        }
    }

    /// Close every daemon connection of the thread with `code`.
    pub fn close_daemon(&self, thread_id: Uuid, code: u16) {
        if let Some(link) = self.lock().daemons.remove(&thread_id) {
            let _ = link.tx.send(DaemonCmd::Close(code));
        }
    }

    /// Threads with a daemon connected.
    pub fn connected_threads(&self) -> HashSet<Uuid> {
        self.lock().daemons.keys().copied().collect()
    }
}
