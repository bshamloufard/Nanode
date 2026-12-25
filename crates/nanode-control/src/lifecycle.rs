//! The thread lifecycle (data-model.md, Thread lifecycle): waking (fresh,
//! restoring a capsule, or resuming a paused machine), pausing to `warm`,
//! archiving to `cold`, re-driving a thread whose daemon is lost, deleting,
//! and the reaper's tick and sweep.
//!
//! Every move is a compare-and-swap in the store; what a driver read before
//! an `await` is read again before it acts. A driver that dies between two
//! steps leaves the thread past its deadline, and the tick drives it again
//! from the step the database says it is at.
//!
//! The cap and the queue: a thread starts holding a slot only through the
//! store's gate ([`crate::store::Store::begin_wake`]), from [`Core::wake`]
//! or [`Core::promote`]. A thread holds a slot while it is `waking`,
//! `active` or `pausing`, or while a machine of it may be running. Every
//! step that gives a slot back (a move out of those states once the machine
//! is paused or gone, and each destroy of a machine whose thread is in none
//! of them) and a raised `max_active_threads` call [`Core::slot_freed`],
//! which starts the queue at once, coalesced ([`Promotions`]); the tick's
//! last step and the sweep do the same for any start that was missed.

mod archive;
mod delete;
mod lost;
mod machines;
mod pause;
mod queue;
mod reaper;
mod sweep;
mod wake;

use std::time::Duration;

use nanode_proto::ErrorCode;
use nanode_proto::common::{ErrorInfo, ThreadState, ThreadStateReason};
use nanode_proto::daemon::{ControlCall, Response};
use uuid::Uuid;

use crate::core::Core;
use crate::hub::DaemonCmd;
use crate::store::{Move, StoreResult};

pub use self::queue::Promotions;
pub use self::sweep::SweepReport;

impl Core {
    /// Do `work` for the thread in the background. When it fails the log says
    /// `failed`; the reaper's tick finds what is left to do.
    pub(crate) fn in_background<F, Fut>(&self, thread_id: Uuid, failed: &'static str, work: F)
    where
        F: FnOnce(Core) -> Fut,
        Fut: Future<Output = StoreResult<()>> + Send + 'static,
    {
        let work = work(self.clone());
        tokio::spawn(async move {
            if let Err(e) = work.await {
                tracing::warn!(%thread_id, error = %e, "{failed}");
            }
        });
    }

    /// Close the open turn `turn_id` with `code` on the daemon's behalf.
    pub async fn close_turn(
        &self,
        thread_id: Uuid,
        turn_id: Uuid,
        code: ErrorCode,
        message: &str,
    ) -> StoreResult<()> {
        let error = ErrorInfo::new(code, message);
        self.commit(thread_id, move |store| async move {
            store.close_turn(thread_id, turn_id, error).await
        })
        .await?;
        Ok(())
    }

    /// Make `m` for the thread (at `generation`, when given) and publish
    /// it. `true` when the thread moved.
    async fn move_thread(
        &self,
        thread_id: Uuid,
        generation: Option<i64>,
        m: Move<'static>,
    ) -> StoreResult<bool> {
        let moved = self
            .commit(thread_id, move |store| async move {
                store.transition(thread_id, generation, &m).await
            })
            .await?;
        Ok(moved.is_some())
    }

    /// After a move into `warm` or `cold`: wake the thread if inputs came
    /// meanwhile (data-model.md, Rules: no stranded messages).
    async fn no_stranded(&self, thread_id: Uuid) -> StoreResult<()> {
        if let Some(t) = self.store.thread(thread_id).await?
            && t.has_pending_inputs()
            && matches!(t.state(), ThreadState::Warm | ThreadState::Cold)
        {
            self.wake_soon(thread_id, ThreadStateReason::PendingInput);
        }
        Ok(())
    }

    /// Close the thread's daemon connection if it holds `generation`.
    fn close_daemon_of(&self, thread_id: Uuid, generation: i64, code: u16) {
        if self
            .hub
            .daemon(thread_id)
            .is_some_and(|l| l.generation == generation)
        {
            self.hub.close_daemon(thread_id, code);
        }
    }

    /// Send a control-plane request to the thread's daemon and wait up to
    /// `timeout` for the answer. `None` when no daemon of `generation` is
    /// connected, it went away, or it did not answer in time.
    pub(crate) async fn ask_daemon(
        &self,
        thread_id: Uuid,
        generation: i64,
        call: ControlCall,
        timeout: Duration,
    ) -> Option<Response> {
        if self
            .hub
            .daemon(thread_id)
            .is_none_or(|l| l.generation != generation)
        {
            return None;
        }
        let (reply, answer) = tokio::sync::oneshot::channel();
        if !self.hub.to_daemon(thread_id, DaemonCmd::Request { call, reply }) {
            return None;
        }
        tokio::select! {
            r = tokio::time::timeout(timeout, answer) => r.ok().and_then(Result::ok),
            () = self.shutdown.cancelled() => None,
        }
    }
}
