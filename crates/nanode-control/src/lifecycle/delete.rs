//! Deleting a thread: its machines, its stored objects, then its row.

use nanode_proto::common::ThreadState;
use nanode_proto::daemon::{ControlCall, Shutdown, close};
use uuid::Uuid;

use crate::capsule::CapsuleThread;
use crate::core::Core;
use crate::store::StoreResult;

impl Core {
    /// `DELETE /v1/threads/{id}`: move the thread to `deleting` and carry
    /// the deletion on in the background. `false` when it was already
    /// `deleting` or gone.
    pub async fn delete_thread(&self, thread_id: Uuid) -> StoreResult<bool> {
        let deadline = self.tunables.archiving_deadline;
        let moved = self
            .commit(thread_id, move |store| async move {
                let c = store.begin_delete(thread_id, deadline).await?;
                Ok((c.is_some(), c.unwrap_or_default()))
            })
            .await?;
        if moved {
            self.delete_soon(thread_id);
        }
        Ok(moved)
    }

    pub(crate) fn delete_soon(&self, thread_id: Uuid) {
        let core = self.clone();
        tokio::spawn(async move {
            if let Err(e) = core.carry_delete(thread_id).await {
                tracing::warn!(%thread_id, error = %e, "deletion failed; the reaper carries it on");
            }
        });
    }

    /// The steps of "Deleting", each safe to repeat: destroy every machine,
    /// delete the thread's objects, delete its rows (usage kept with a null
    /// thread), and tell its owner's sockets.
    pub async fn carry_delete(&self, thread_id: Uuid) -> StoreResult<()> {
        let Some(thread) = self.store.thread(thread_id).await? else {
            return Ok(());
        };
        if thread.state() != ThreadState::Deleting {
            return Ok(());
        }
        if let Some(link) = self.hub.daemon(thread_id) {
            let call = ControlCall::Shutdown(Shutdown {
                reason: "deleted".to_owned(),
            });
            let _ = self
                .ask_daemon(thread_id, link.generation, call, self.tunables.shutdown_wait)
                .await;
            self.hub.close_daemon(thread_id, close::STALE_GENERATION);
        }
        // 1. Machines. Then the slot (if the thread held one) goes to the
        //    queue, so the next machine never runs beside this one.
        self.destroy_sandboxes(thread_id, None).await;
        if self.machines_left(thread_id).await? {
            tracing::warn!(%thread_id, "a machine is still there; deleting again later");
            return Ok(());
        }
        self.machine_given_up(thread.user_id).await;
        // 2. Objects in storage: artifacts, then capsules (whose deletion
        //    writes the storage meter's last row for the thread).
        if let Err(e) = crate::artifacts::delete_all(self, thread.user_id, thread_id).await {
            tracing::warn!(%thread_id, error = %e, "deleting the thread's artifacts failed; trying later");
            return Ok(());
        }
        let ct = CapsuleThread {
            thread_id,
            user_id: thread.user_id,
            generation: thread.generation,
        };
        if let Err(e) = self.capsules.delete_all(ct).await {
            tracing::warn!(%thread_id, error = %e, "deleting the thread's objects failed; trying later");
            return Ok(());
        }
        // 3, 4. Rows, then the patch.
        if let Some(deleted) = self.store.delete_thread_row(thread_id).await? {
            let user_id = deleted.user_id;
            tracing::info!(%thread_id, children = deleted.children.len(), "thread deleted");
            self.hub.thread_deleted(thread_id, user_id, deleted.rev);
            // The threads started from it lost their `parent_thread_id`.
            for child in &deleted.children {
                self.hub.thread_patch(child);
            }
            // The account's deletion goes on once its last thread is gone,
            // without waiting for the reaper.
            if self.store.account_deleting(user_id).await? {
                crate::account::carry_soon(self, user_id);
            }
        }
        Ok(())
    }
}
